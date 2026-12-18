#!/usr/bin/env bash
set -euo pipefail

# RUSTSEC-2026-0620 affects the AVX-512 backend; require the serial backend.
cfg=$(cargo rustc --locked -p curve25519-dalek --lib -- --print cfg)
backends=$(printf '%s\n' "$cfg" | grep '^curve25519_dalek_backend=' || true)
if [[ "$backends" != 'curve25519_dalek_backend="serial"' ]]; then
    printf 'Expected only the serial curve25519-dalek backend; found: %s\n' "${backends:-none}" >&2
    exit 1
fi
printf '%s\n' 'curve25519-dalek uses the serial backend'
