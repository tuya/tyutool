#!/usr/bin/env bash
set -euo pipefail

sudo apt-get update
sudo apt-get install -y musl-tools linux-libc-dev

# Vendored libusb needs Linux UAPI headers. Keep glibc's headers out of
# musl-gcc's search path and leave the runner's system include tree untouched.
headers=$(mktemp -d "$RUNNER_TEMP/musl-uapi.XXXXXX")
ln -s /usr/include/linux /usr/include/asm-generic /usr/include/x86_64-linux-gnu/asm "$headers/"
echo "CFLAGS_x86_64_unknown_linux_musl=-isystem $headers" >> "$GITHUB_ENV"
