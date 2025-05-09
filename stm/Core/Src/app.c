#include "main.h"
#include "app.h"
#include "stm32c0xx_hal_uart.h"
#include <stdio.h>
#include <string.h>

#define USARTx (USART2)

struct {
    uint8_t data[256];
    size_t data_expected;
    volatile size_t filled;
} incoming_buffer;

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
    incoming_buffer.filled++;
}

void APP_Setup(void) {
    UART_SendString("App started\n");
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
    char buffer[256];
    static size_t counter = 0;
    int len = snprintf(buffer, sizeof(buffer), "Len: %u\n", ++counter);
    APP_TransmitPacket(buffer, len);
}
