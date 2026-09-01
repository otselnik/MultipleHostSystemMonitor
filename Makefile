SHELL := /bin/sh

APP_ID := multihostmonitor
BIN_NAME := multihost-monitor

PREFIX ?= /usr/local
BINDIR ?= $(PREFIX)/bin
DATADIR ?= $(PREFIX)/share
DESTDIR ?=

CARGO ?= cargo
CARGO_TARGET_DIR ?= target
INSTALL ?= install
SED ?= sed

export CARGO_TARGET_DIR

RELEASE_BIN := $(CARGO_TARGET_DIR)/release/$(BIN_NAME)
SOURCE_FILES := Cargo.toml Cargo.lock assets/app-icon.png $(wildcard src/*.rs assets/i18n/*.json)
DESKTOP_TEMPLATE := assets/linux/$(APP_ID).desktop.in
DESKTOP_BUILD := $(CARGO_TARGET_DIR)/install/$(APP_ID).desktop
ICON := assets/linux/$(APP_ID).png

.PHONY: all build install uninstall clean FORCE

all: build

build: $(RELEASE_BIN)

$(RELEASE_BIN): $(SOURCE_FILES)
	$(CARGO) build --locked --release

$(DESKTOP_BUILD): $(DESKTOP_TEMPLATE) Makefile FORCE
	mkdir -p "$(@D)"
	$(SED) 's|@BINDIR@|$(BINDIR)|g' "$<" > "$@"

install: build $(DESKTOP_BUILD)
	$(INSTALL) -Dm755 "$(RELEASE_BIN)" "$(DESTDIR)$(BINDIR)/$(BIN_NAME)"
	$(INSTALL) -Dm644 "$(DESKTOP_BUILD)" "$(DESTDIR)$(DATADIR)/applications/$(APP_ID).desktop"
	$(INSTALL) -Dm644 "$(ICON)" "$(DESTDIR)$(DATADIR)/icons/hicolor/512x512/apps/$(APP_ID).png"
	@echo "Installed $(BIN_NAME) under $(DESTDIR)$(PREFIX)"

uninstall:
	rm -f "$(DESTDIR)$(BINDIR)/$(BIN_NAME)"
	rm -f "$(DESTDIR)$(DATADIR)/applications/$(APP_ID).desktop"
	rm -f "$(DESTDIR)$(DATADIR)/icons/hicolor/512x512/apps/$(APP_ID).png"
	@echo "Uninstalled $(BIN_NAME) from $(DESTDIR)$(PREFIX)"

clean:
	$(CARGO) clean

FORCE:
