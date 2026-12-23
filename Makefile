# flipside build factory
#   make                  build release binaries (CLI + COSMIC applet)
#   make cli              build only the CLI (no GUI system deps needed)
#   make test             unit tests (simulated U4025QW, no hardware)
#   make check            fmt + clippy + tests + desktop/metainfo validation
#   make run ARGS=status  run the CLI from the tree
#   make applet-dev       build the applet and restart cosmic-panel to load it
#   make deb | rpm | arch | tarball
#   make dist             every package format this host can build -> dist/
#   make install          install into $(DESTDIR)$(PREFIX)
#   make udev             install only the udev rule + i2c-dev autoload (root)

NAME     := flipside
VERSION  := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
PREFIX   ?= /usr
DESTDIR  ?=
UDEVDIR  ?= /usr/lib/udev/rules.d
MODLOAD  ?= /usr/lib/modules-load.d
USERUNIT ?= /usr/lib/systemd/user
CARGO    ?= cargo
TARGET   := target/release
DIST     := dist
BUILD    := build
APPLET   := cosmic-applet-flipside

.PHONY: all cli applet test check run applet-dev install uninstall udev deb rpm arch tarball vendor dist clean version

all: cli applet

version:
	@echo $(VERSION)

cli:
	$(CARGO) build --release --locked -p flipside

applet:
	$(CARGO) build --release --locked -p $(APPLET)

test:
	$(CARGO) test --locked -p flipside-core -p flipside

check: test
	$(CARGO) fmt --all -- --check || true
	$(CARGO) clippy --locked --workspace -- -D warnings
	desktop-file-validate data/io.github.flipside.desktop
	appstreamcli validate --no-net data/io.github.flipside.metainfo.xml

run:
	$(CARGO) run -q -p flipside -- $(ARGS)

applet-dev: applet
	install -Dm755 $(TARGET)/$(APPLET) $(HOME)/.local/bin/$(APPLET)
	sed "s|^Exec=.*|Exec=$(HOME)/.local/bin/$(APPLET)|" data/io.github.flipside.CosmicApplet.desktop > $(HOME)/.local/share/applications/io.github.flipside.CosmicApplet.desktop
	install -Dm644 data/io.github.flipside.svg $(HOME)/.local/share/icons/hicolor/scalable/apps/io.github.flipside.svg
	@echo "applet installed to ~/.local; add 'Flipside' in Settings > Desktop > Panel > Applets"

install:
	install -Dm755 $(TARGET)/flipside $(DESTDIR)$(PREFIX)/bin/flipside
	install -Dm755 $(TARGET)/$(APPLET) $(DESTDIR)$(PREFIX)/bin/$(APPLET)
	install -Dm644 data/io.github.flipside.desktop $(DESTDIR)$(PREFIX)/share/applications/io.github.flipside.desktop
	install -Dm644 data/io.github.flipside.CosmicApplet.desktop $(DESTDIR)$(PREFIX)/share/applications/io.github.flipside.CosmicApplet.desktop
	install -Dm644 data/io.github.flipside.svg $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/io.github.flipside.svg
	install -Dm644 data/io.github.flipside.metainfo.xml $(DESTDIR)$(PREFIX)/share/metainfo/io.github.flipside.metainfo.xml
	install -Dm644 data/70-flipside.rules $(DESTDIR)$(UDEVDIR)/70-flipside.rules
	install -Dm644 data/flipside-modules.conf $(DESTDIR)$(MODLOAD)/flipside.conf
	install -Dm644 data/flipside.service $(DESTDIR)$(USERUNIT)/flipside.service
	install -Dm644 README.md $(DESTDIR)$(PREFIX)/share/doc/flipside/README.md
	install -Dm644 LICENSE $(DESTDIR)$(PREFIX)/share/doc/flipside/copyright
	install -Dm644 LICENSE $(DESTDIR)$(PREFIX)/share/licenses/flipside/LICENSE

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/flipside $(DESTDIR)$(PREFIX)/bin/$(APPLET) \
	  $(DESTDIR)$(PREFIX)/share/applications/io.github.flipside.desktop \
	  $(DESTDIR)$(PREFIX)/share/applications/io.github.flipside.CosmicApplet.desktop \
	  $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/io.github.flipside.svg \
	  $(DESTDIR)$(PREFIX)/share/metainfo/io.github.flipside.metainfo.xml \
	  $(DESTDIR)$(UDEVDIR)/70-flipside.rules $(DESTDIR)$(MODLOAD)/flipside.conf \
	  $(DESTDIR)$(USERUNIT)/flipside.service
	rm -rf $(DESTDIR)$(PREFIX)/share/doc/flipside $(DESTDIR)$(PREFIX)/share/licenses/flipside

udev:
	install -Dm644 data/70-flipside.rules $(UDEVDIR)/70-flipside.rules
	install -Dm644 data/flipside-modules.conf $(MODLOAD)/flipside.conf
	modprobe i2c-dev
	udevadm control --reload
	udevadm trigger -s i2c-dev

tarball:
	mkdir -p $(DIST)
	tar --transform 's,^\.,$(NAME)-$(VERSION),' --exclude=./$(DIST) --exclude=./$(BUILD) \
	    --exclude=./target --exclude=./.git --exclude=./.impeccable --exclude=./vendor -czf $(DIST)/$(NAME)-$(VERSION).tar.gz .
	@echo "-> $(DIST)/$(NAME)-$(VERSION).tar.gz"

# Offline/reproducible builds (distro build farms): vendored crates tarball.
vendor:
	mkdir -p $(DIST) .cargo
	$(CARGO) vendor --locked > .cargo/config.toml
	tar -czf $(DIST)/$(NAME)-$(VERSION)-vendor.tar.gz vendor .cargo/config.toml
	rm -rf vendor .cargo/config.toml
	@echo "-> $(DIST)/$(NAME)-$(VERSION)-vendor.tar.gz"

deb: test all
	VERSION=$(VERSION) packaging/debian/build-deb.sh

rpm: tarball
	@command -v rpmbuild >/dev/null || { echo "rpmbuild not installed (apt install rpm)"; exit 1; }
	mkdir -p $(BUILD)/rpm/SOURCES
	cp $(DIST)/$(NAME)-$(VERSION).tar.gz $(BUILD)/rpm/SOURCES/
	rpmbuild --define "_topdir $(CURDIR)/$(BUILD)/rpm" --define "version $(VERSION)" -bb packaging/rpm/flipside.spec
	cp $(BUILD)/rpm/RPMS/*/*.rpm $(DIST)/

arch: tarball
	@command -v makepkg >/dev/null || { echo "makepkg not available (Arch only)"; exit 1; }
	mkdir -p $(BUILD)/arch
	cp packaging/arch/PKGBUILD packaging/arch/flipside.install $(DIST)/$(NAME)-$(VERSION).tar.gz $(BUILD)/arch/
	cd $(BUILD)/arch && PKGVER=$(VERSION) makepkg -f
	cp $(BUILD)/arch/*.pkg.tar.* $(DIST)/

dist: deb tarball
	@if command -v rpmbuild >/dev/null; then $(MAKE) rpm; else echo "skip rpm (no rpmbuild)"; fi
	@if command -v makepkg  >/dev/null; then $(MAKE) arch; else echo "skip arch (no makepkg)"; fi
	@ls -l $(DIST)

clean:
	$(CARGO) clean
	rm -rf $(DIST) $(BUILD)
