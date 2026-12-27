#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../tests/device"

adb shell pm list packages | grep -i -E 'tts|speech' || true
adb logcat -c
status=0
timeout 1500 nsh test --target android device.test.tsx || status=$?
if [ "$status" -ne 0 ]; then
  adb logcat -d | grep -i -E 'tts|texttospeech|nsh|AndroidRuntime|DEBUG' | tail -n 500 || true
fi
exit "$status"
