#include "main.h"
#include "app.h"
#include "stm32c0xx_hal_uart.h"
#include <stdio.h>
#include <stdbool.h>
#include <string.h>

#define USARTx (USART2)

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

void APP_Loop(void) {
    static size_t counter = 0;
    if (packet_buffer.ready) {
        counter++;
        packet_buffer.ready = false;
        char buffer[256];
        int len = snprintf(buffer, sizeof(buffer), "Counter: %u\n", counter);
        APP_TransmitPacket(buffer, len);
    }
}
