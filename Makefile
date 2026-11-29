# The plugin ID Navidrome uses is the .ndp filename, and it names the
# [PluginConfig.<id>] section, so rename freely.
ID   ?= teal-scrobbler
WASM := target/wasm32-wasip1/release/navidrome_teal.wasm

.PHONY: package test clean
package: dist/$(ID).ndp

test:
	cargo test

$(WASM): $(wildcard src/*.rs) Cargo.toml Cargo.lock
	cargo build --release --target wasm32-wasip1

dist/$(ID).ndp: $(WASM) manifest.json
	mkdir -p dist/pkg
	cp $(WASM) dist/pkg/plugin.wasm
	cp manifest.json dist/pkg/manifest.json
	rm -f $@
	zip -j $@ dist/pkg/manifest.json dist/pkg/plugin.wasm

clean:
	cargo clean
	rm -rf dist
