/* address_myos.h - see address_myos.c. Both return memory for the caller to free, or NULL. */
#ifndef ADDRESS_MYOS_H
#define ADDRESS_MYOS_H
#include <stdbool.h>
char *myos_address(const char *text);
char *myos_readable(const char *url);
#endif
