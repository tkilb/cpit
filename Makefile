BINDIR ?= $(HOME)/bin
CONFIGDIR ?= $(HOME)/.config/cpit
SYSTEMDDIR ?= $(HOME)/.config/systemd/user

.PHONY: all build install install-config install-service verify

all: install

build:
	cargo build --release

install: build install-config
	mkdir -p "$(BINDIR)"
	install -m 0755 target/release/cpit "$(BINDIR)/cpit"
	@echo "Installed cpit to $(BINDIR)/cpit"

install-config:
	mkdir -p "$(CONFIGDIR)/devices" "$(CONFIGDIR)/profiles"
	@for f in examples/config/devices/*.yaml; do \
		base="$$(basename "$$f")"; \
		dest="$(CONFIGDIR)/devices/$$base"; \
		if [ ! -e "$$dest" ]; then \
			cp "$$f" "$$dest"; \
			echo "Copied sample device config to $$dest"; \
		else \
			echo "Preserved existing $$dest"; \
		fi; \
	done
	@for f in examples/config/profiles/*.yaml; do \
		base="$$(basename "$$f")"; \
		dest="$(CONFIGDIR)/profiles/$$base"; \
		if [ ! -e "$$dest" ]; then \
			cp "$$f" "$$dest"; \
			echo "Copied sample profile config to $$dest"; \
		else \
			echo "Preserved existing $$dest"; \
		fi; \
	done

install-service:
	mkdir -p "$(SYSTEMDDIR)"
	install -m 0644 systemd/cpit.service "$(SYSTEMDDIR)/cpit.service"
	@echo "Installed systemd user unit to $(SYSTEMDDIR)/cpit.service"

verify:
	./scripts/verify.sh
