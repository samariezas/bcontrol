#include "main.h"
#include "app.h"
#include "stm32c0xx_hal_uart.h"
#include <stdio.h>
#include <stdbool.h>
#include <string.h>

#define USARTx (USART2)

#define TOGGLE_CLK() do { HAL_GPIO_TogglePin(CLK_GPIO_Port, CLK_Pin); } while(0)
#define TIMER_ENABLE() do { TIM3->CNT = 0; TIM3->CR1 |= TIM_CR1_CEN; } while(0)
#define TIMER_DISABLE() do { TIM3->CR1 &= ~TIM_CR1_CEN; } while(0)
#define TIMER_SET_PRESCALER(psc) do { TIM3->PSC = (psc); } while(0)

typedef enum {
    reader_state_waiting_for_init_byte,
    reader_state_waiting_for_len,
    reader_state_waiting_for_data,
    reader_state_waiting_for_crc,
} reader_state_t;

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

static struct __attribute__((packed)) {
    uint8_t timer_enabled;
    uint8_t output_enabled; 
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

typedef struct __attribute__((packed)) {
    uint8_t type;
    union {
        struct {
            uint32_t frequency_prescaler;
        } frequency_update;
        struct {
            uint8_t clock_running;
            uint8_t jump;
            uint8_t load;
            uint8_t clear;
            uint8_t output;
        } flags;
    } payload;
} packet_t;

static void APP_HandlePacketRX(void) {
    size_t len = packet_buffer.len;
    if (len < 1) return;

    packet_t *packet = (packet_t*)packet_buffer.data;
    if (packet->type == 1) {
        if (len != 1) return;
        TOGGLE_CLK();
    } else if (packet->type == 2) {
        if (len != 1 + sizeof(packet->payload.frequency_update)) return;

        TIMER_SET_PRESCALER(packet->payload.frequency_update.frequency_prescaler);
    } else if (packet->type == 3) {
        if (len != 1 + sizeof(packet->payload.flags)) return;

        if (packet->payload.flags.clock_running) TIMER_ENABLE();
        else TIMER_DISABLE();
    }
}

void APP_Loop(void) {
    static size_t counter = 0;
    if (packet_buffer.ready) {
        APP_HandlePacketRX();
        packet_buffer.ready = false;
    }
}
