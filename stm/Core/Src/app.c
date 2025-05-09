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
    while (!(USARTx->ISR & USART_ISR_TC));
}

static void UART_Send(const uint8_t *data, size_t length) {
    while (length--) {
        while (!(USARTx->ISR & USART_ISR_TXE_TXFNF));
        USARTx->TDR = *(data++);
    }
    while (!(USARTx->ISR & USART_ISR_TC));
}

static void UART_SendString(const char *s) {
    UART_Send((const uint8_t*)s, strlen(s));
}

void APP_PushUartByte(uint8_t byte) {
    incoming_buffer.filled++;
}

void APP_Setup(void) {
    UART_SendString("App started\n");
}

void APP_Loop(void) {
    char buffer[256];
    int len = snprintf(buffer, sizeof(buffer), "Len: %u\n", incoming_buffer.filled);
    UART_Send((uint8_t*)buffer, len);
}
