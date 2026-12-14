// mbedTLS options for the TV build (Samsung Emscripten, fastcomp asm.js backend).
// The JS backend does not support GNU extended inline asm: with it, the
// constant-time helpers compile to code asm2wasm rejects. Plain C is used.
#undef MBEDTLS_HAVE_ASM
#undef MBEDTLS_AESNI_C
#undef MBEDTLS_AESCE_C
#undef MBEDTLS_PADLOCK_C
