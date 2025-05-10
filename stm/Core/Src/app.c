#include "main.h"
#include "app.h"
#include "stm32c0xx_hal.h"
#include "stm32c0xx_hal_uart.h"
#include "stm32c0xx_hal_gpio.h"
#include <stdio.h>
#include <stdbool.h>
#include <string.h>

#define USARTx (USART2)

#define TOGGLE_CLK() do { HAL_GPIO_TogglePin(CLK_GPIO_Port, CLK_Pin); } while(0)
#define TIMER_ENABLE() do { TIM3->CNT = 0; TIM3->CR1 |= TIM_CR1_CEN; } while(0)
#define TIMER_DISABLE() do { TIM3->CR1 &= ~TIM_CR1_CEN; } while(0)
#define TIMER_SET_PRESCALER(psc) do { TIM3->PSC = (psc); } while(0)

#define SET_JUMP(X) do { HAL_GPIO_WritePin(JMP_GPIO_Port, JMP_Pin, ((X) ? GPIO_PIN_RESET : GPIO_PIN_RESET)); } while(0)
#define SET_INCREMENT(X) do { HAL_GPIO_WritePin(CE_GPIO_Port, CE_Pin, ((X) ? GPIO_PIN_RESET : GPIO_PIN_RESET)); } while(0)
#define SET_CLEAR(X) do { HAL_GPIO_WritePin(CLR_GPIO_Port, CLR_Pin, ((X) ? GPIO_PIN_RESET : GPIO_PIN_RESET)); } while(0)
#define SET_OUTPUT(X) do { HAL_GPIO_WritePin(OE_GPIO_Port, OE_Pin, ((X) ? GPIO_PIN_RESET : GPIO_PIN_RESET)); } while(0)

typedef enum {
    reader_state_waiting_for_init_byte,
    reader_state_waiting_for_len,
    reader_state_waiting_for_data,
    reader_state_waiting_for_crc,
} reader_state_t;

typedef enum {
    packet_type_toggle_clk = 1,
    packet_type_change_frequency = 2,
    packet_type_toggle_clock_enable = 3,
    packet_type_toggle_jump = 4,
    packet_type_toggle_increment = 5,
    packet_type_toggle_clear = 6,
    packet_type_toggle_output = 7,
} packet_type_t;

static struct {
    uint16_t crc;
    uint8_t data[256];
    size_t len_expected;
    reader_state_t state;
    volatile size_t filled;
} incoming_buffer;

static struct {
    uint8_t data[256];
    size_t len;
    bool ready;
} packet_buffer;

typedef struct __attribute__((packed)) {
    uint8_t clock_running;
    uint8_t increment;
    uint8_t jump;
    uint8_t clear;
    uint8_t output;
} flags_payload_t;

typedef struct __attribute__((packed)) {
    uint8_t type;
    union {
        struct {
            uint32_t frequency_prescaler;
        } frequency_update;
        flags_payload_t flags;
    } payload;
} packet_t;

static struct __attribute__((packed)) {
    uint32_t frequency_prescaler;
    flags_payload_t flags;
} app_status;

static void UART_SendByte(uint8_t data) {
    while (!(USARTx->ISR & USART_ISR_TXE_TXFNF));
    USARTx->TDR = data;
}

static void UART_Send(const uint8_t *data, size_t length) {
    while (length--) {
        while (!(USARTx->ISR & USART_ISR_TXE_TXFNF));
        USARTx->TDR = *(data++);
    }
}

static void UART_SendString(const char *s) {
    UART_Send((const uint8_t*)s, strlen(s));
}

static uint16_t crc16(uint16_t crcValue, uint8_t newByte) {
    const uint16_t polynomial = 0x3D65;
	for (uint8_t i = 0; i < 8; i++) {
		if (((crcValue & 0x8000) >> 8) ^ (newByte & 0x80)) {
			crcValue = (crcValue << 1) ^ polynomial;
		} else {
			crcValue = (crcValue << 1);
		}
		newByte <<= 1;
	}
	return crcValue;
}

void APP_PushUartByte(uint8_t byte) {
    switch (incoming_buffer.state) {
        case reader_state_waiting_for_init_byte: {
            if (packet_buffer.ready) return;
            if (byte == 0xA1) {
                incoming_buffer.crc = crc16(0, byte);
                incoming_buffer.state = reader_state_waiting_for_len;
            }
        }; break;
        case reader_state_waiting_for_len: {
            incoming_buffer.crc = crc16(incoming_buffer.crc, byte);
            incoming_buffer.len_expected = byte;
            incoming_buffer.filled = 0;
            incoming_buffer.state = reader_state_waiting_for_data;
        }; break;
        case reader_state_waiting_for_data: {
            incoming_buffer.crc = crc16(incoming_buffer.crc, byte);
            incoming_buffer.data[incoming_buffer.filled++] = byte;
            if (incoming_buffer.filled >= incoming_buffer.len_expected) {
                memcpy(packet_buffer.data, incoming_buffer.data, incoming_buffer.len_expected);
                packet_buffer.len = incoming_buffer.len_expected;
                incoming_buffer.state = reader_state_waiting_for_crc;
                incoming_buffer.filled = 0;
            }
        }; break;
        case reader_state_waiting_for_crc: {
            incoming_buffer.data[incoming_buffer.filled++] = byte;
            uint16_t expected_crc = incoming_buffer.crc ^ 0xffff;
            if (incoming_buffer.filled >= 2) {
                uint16_t crc = (uint16_t)(incoming_buffer.data[0]) | ((uint16_t)(incoming_buffer.data[1]) << 8);
                if (crc == expected_crc) {
                    packet_buffer.ready = true;
                }
                incoming_buffer.state = reader_state_waiting_for_init_byte;
            }
        }; break;
    }
}

void APP_Setup(void) {
    incoming_buffer.state = reader_state_waiting_for_init_byte;
    packet_buffer.ready = false;
}

void APP_TransmitPacket(const uint8_t *data, size_t length) {
    if (length > 0xff) {
        Error_Handler();
    }
    uint16_t crc = 0x0000;
    for (size_t i = 0; i < length; i++) {
        crc = crc16(crc, data[i]);
    }
    crc ^= 0xffff;
    UART_SendByte(0xA1);
    UART_SendByte((uint8_t)length);
    UART_Send(data, length);
    UART_SendByte(crc & 0xff);
    UART_SendByte((crc >> 8) & 0xff);
}

static void APP_HandlePacketRX(void) {
    size_t len = packet_buffer.len;
    if (len < 1) return;
    len--;

    packet_t *packet = (packet_t*)packet_buffer.data;
    switch ((packet_type_t)packet->type) {
        case packet_type_toggle_clk: {
            if (len != 0) break;
            if (app_status.flags.clock_running) break;
            TOGGLE_CLK();
        }; break;
        case packet_type_change_frequency: {
            if (len != sizeof(packet->payload.frequency_update)) break;
            app_status.frequency_prescaler = packet->payload.frequency_update.frequency_prescaler;
            TIMER_SET_PRESCALER(app_status.frequency_prescaler);
        }; break;
        case packet_type_toggle_clock_enable: {
            if (len != 0) break;
            app_status.flags.clock_running = !app_status.flags.clock_running;
            if (app_status.flags.clock_running) TIMER_ENABLE();
            else TIMER_DISABLE();
        }; break;
        case packet_type_toggle_jump: {
            if (len != 0) break;

            // break if would enable both output and jump
            if (app_status.flags.output && !app_status.flags.jump) break;
            app_status.flags.jump = !app_status.flags.jump;
            SET_JUMP(app_status.flags.jump);
        }; break;
        case packet_type_toggle_increment: {
            if (len != 0) break;
            app_status.flags.increment = !app_status.flags.increment;
            SET_INCREMENT(app_status.flags.jump);
        }; break;
        case packet_type_toggle_clear: {
            if (len != 0) break;
            app_status.flags.clear = !app_status.flags.clear;
            SET_CLEAR(app_status.flags.jump);
        }; break;
        case packet_type_toggle_output: {
            if (len != 0) break;

            // break if would enable both output and jump
            if (app_status.flags.jump && !app_status.flags.output) break;
            app_status.flags.output = !app_status.flags.output;
            SET_OUTPUT(app_status.flags.jump);
        }; break;
    }
}

static void APP_TxStatus(void) {
    APP_TransmitPacket((const uint8_t*)&app_status, sizeof(app_status));
}

void APP_Loop(void) {
    static uint32_t last_tx = 0;
    uint32_t current_tick = HAL_GetTick();
    if (packet_buffer.ready) {
        APP_HandlePacketRX();
        APP_TxStatus();
        last_tx = current_tick;
        packet_buffer.ready = false;
    }

    if ((current_tick - last_tx) >= 200) {
        last_tx = current_tick;
        APP_TxStatus();
    }
}
