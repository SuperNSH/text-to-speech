#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(cargo metadata --no-deps --format-version 1 | jq -er '.packages[] | select(.name == "nsh-text-to-speech") | .version')
package=$PWD/target/package/nsh-text-to-speech-$version
if [ ! -d "$package" ]; then
  [ -f "$package.crate" ] || { echo "missing $package.crate; run scripts/publish-crates.sh verify first" >&2; exit 1; }
  tar xzf "$package.crate" -C target/package
fi

app=$(mktemp -d)
trap 'rm -rf "$app"' EXIT
cd "$app"
echo '{ "name": "consumer", "id": "dev.supernsh.consumer", "entry": "App.tsx" }' > nsh.json
cat > App.tsx <<'TSX'
import { mount, Text } from "nsh";
import { Speech, SpeechError } from "nsh-text-to-speech";
import { memoryBackend } from "nsh-text-to-speech/memory";
import { rustBackend } from "nsh-text-to-speech/rust";

const speech = new Speech({ backend: memoryBackend() });
const label = `${typeof speech.speak}:${typeof rustBackend}:${typeof SpeechError}`;

mount(() => <Text>{label}</Text>);
TSX
nsh init .
nsh add --path "$package"
nsh check
grep -q 'speak(text: string, interrupt: boolean): Promise<number>' .nsh/types/nsh-text-to-speech/native.d.ts
grep -q 'setEventHandler(handler: (value: NativeUtteranceEvent) => void): void;' .nsh/types/nsh-text-to-speech/native.d.ts
nsh build
sed -i.bak 's/rustBackend/rustBackendd/g' App.tsx
if nsh check > check.log 2>&1; then echo "nsh check accepted a misspelled import" >&2; exit 1; fi
grep -q "rustBackendd" check.log
