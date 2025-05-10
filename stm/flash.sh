#!/usr/bin/env bash
set -ex
st-flash write ./build/bcontrol.bin 0x8000000
