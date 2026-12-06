CARGO ?= cargo
CARGO_TARGET_DIR ?= target
PREFIX ?= $(HOME)/.local
BINDIR ?= $(PREFIX)/bin
DATADIR ?= $(PREFIX)/share

export SCRAPDECK_INSTALL_BIN_DIR := $(BINDIR)
export SCRAPDECK_INSTALL_DATA_DIR := $(DATADIR)
export SCRAPDECK_INSTALL_ROOT := $(DESTDIR)

.PHONY: build build-capture build-mcp install install-capture install-desktop install-mcp

build:
	$(CARGO) build --release --locked --target-dir "$(CARGO_TARGET_DIR)" --bin scrapdeck

build-capture:
	$(CARGO) build --release --locked --target-dir "$(CARGO_TARGET_DIR)" -p scrapdeck-capture

build-mcp:
	$(CARGO) build --release --locked --target-dir "$(CARGO_TARGET_DIR)" -p scrapdeck-mcp

install-mcp: build-mcp
	install -Dm755 "$(CARGO_TARGET_DIR)/release/scrapdeck-mcp" "$(DESTDIR)$(BINDIR)/scrapdeck-mcp"

install-capture: build-capture scrapdeck-capture.service.in
	@set -eu; \
	executable="$$SCRAPDECK_INSTALL_BIN_DIR/scrapdeck-capture"; \
	case "$$executable" in /*) ;; *) printf '%s\n' 'BINDIR must be absolute' >&2; exit 1;; esac; \
	entry=$$(mktemp); \
	trap 'rm -f "$$entry"' EXIT HUP INT TERM; \
	service_executable=$$(printf '%s' "$$executable" | sed 's/[\\"]/\\&/g; s/%/%%/g'); \
	cat scrapdeck-capture.service.in > "$$entry"; \
	printf 'ExecStart=:"%s" serve\n' "$$service_executable" >> "$$entry"; \
	install -Dm755 "$(CARGO_TARGET_DIR)/release/scrapdeck-capture" "$$SCRAPDECK_INSTALL_ROOT$$executable"; \
	install -Dm644 "$$entry" "$$SCRAPDECK_INSTALL_ROOT$$SCRAPDECK_INSTALL_DATA_DIR/systemd/user/scrapdeck-capture.service"

install: install-capture install-mcp install-desktop

# Pass the executable path as an argument so launchers can expand literal percent signs.
install-desktop: build scrapdeck.desktop scrapdeck.service.in logo.png
	@set -eu; \
	executable="$$SCRAPDECK_INSTALL_BIN_DIR/scrapdeck"; \
	icon="$$SCRAPDECK_INSTALL_DATA_DIR/pixmaps/scrapdeck.png"; \
	case "$$executable" in /*) ;; *) printf '%s\n' 'BINDIR must be absolute' >&2; exit 1;; esac; \
	entry=$$(mktemp); \
	trap 'rm -f "$$entry"' EXIT HUP INT TERM; \
	sed '/^Exec=/d; /^Icon=/d' scrapdeck.desktop > "$$entry"; \
	escaped=$$(printf '%s' "$$executable" | sed 's/\\/\\\\\\\\/g; s/["`$$]/\\\\&/g; s/%/%%/g'); \
	launcher='Exec=/bin/sh -c "exec \\"\\$$1\\"" scrapdeck'; \
	printf '%s "%s"\n' "$$launcher" "$$escaped" >> "$$entry"; \
	case "$$icon" in \
		/*) icon_entry=$$(printf '%s' "$$icon" | sed 's/\\/\\\\/g');; \
		*) icon_entry=scrapdeck;; \
	esac; \
	printf 'Icon=%s\n' "$$icon_entry" >> "$$entry"; \
	install -Dm755 "$(CARGO_TARGET_DIR)/release/scrapdeck" "$$SCRAPDECK_INSTALL_ROOT$$executable"; \
	install -Dm644 logo.png "$$SCRAPDECK_INSTALL_ROOT$$icon"; \
	install -Dm644 "$$entry" "$$SCRAPDECK_INSTALL_ROOT$$SCRAPDECK_INSTALL_DATA_DIR/applications/scrapdeck.desktop"; \
	service_executable=$$(printf '%s' "$$executable" | sed 's/[\\"]/\\&/g; s/%/%%/g'); \
	cat scrapdeck.service.in > "$$entry"; \
	printf 'ExecStart=:"%s" --service\n' "$$service_executable" >> "$$entry"; \
	install -Dm644 "$$entry" "$$SCRAPDECK_INSTALL_ROOT$$SCRAPDECK_INSTALL_DATA_DIR/systemd/user/scrapdeck.service"
