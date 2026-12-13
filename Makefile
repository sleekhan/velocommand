.PHONY: image build build-intel dmg test install clean

IMAGE := velocommand-builder:latest
TARGET ?= aarch64-apple-darwin

image:
	docker build -t $(IMAGE) -f docker/Dockerfile.macos .

build:
	chmod +x scripts/build-docker.sh scripts/install-macos.sh scripts/build-dmg.sh
	./scripts/build-docker.sh $(TARGET)

build-intel:
	chmod +x scripts/build-docker.sh
	./scripts/build-docker.sh x86_64-apple-darwin

dmg:
	chmod +x scripts/build-dmg.sh
	./scripts/build-dmg.sh arm64

test:
	docker run --rm \
		-v "$(PWD):/workspace" \
		-v velocommand-cargo-cache:/usr/local/cargo/registry \
		-v velocommand-cargo-git:/usr/local/cargo/git \
		-w /workspace \
		$(IMAGE) \
		cargo test

install:
	chmod +x scripts/install-macos.sh
	./scripts/install-macos.sh

clean:
	rm -rf target dist
