#
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at http://mozilla.org/MPL/2.0/.
#

#
# Copyright 2026 MNX Cloud, Inc.
#

NAME = smartos-ui
RUST_TOOLCHAIN = 1.75.0

ENGBLD_USE_BUILDIMAGE = false
ENGBLD_BITS_UPLOAD_IMGAPI = false

ENGINEERING_MAKEFILES := Makefile.defs Makefile.rust.defs Makefile.deps Makefile.targ Makefile.rust.targ
ifneq ($(words $(wildcard $(addprefix deps/eng/tools/mk/,$(ENGINEERING_MAKEFILES)))),5)
$(error Missing engineering Makefiles; run git submodule update --init deps/eng)
endif

include ./deps/eng/tools/mk/Makefile.defs
include ./deps/eng/tools/mk/Makefile.rust.defs

export STAMP

BUILD_PLATFORM = 20210826T002459Z
RELEASE_TARBALL :=	$(NAME)-pkg-$(STAMP).tar.gz
RELSTAGEDIR :=		/tmp/$(NAME)-$(STAMP)

SMF_MANIFESTS = smf/manifests/smartos-ui.xml smf/manifests/smartos-ui-executor.xml

J2_FILES ?= $(shell find $(TOP)/ui/templates -type f \( -name '*.j2' -o -name '*.svg' \))
JS_FILES ?= $(filter-out $(TOP)/ui/assets/main.js,$(wildcard $(TOP)/ui/assets/*.js $(TOP)/ui/assets/*.mjs))
NPM_INSTALLED = ui/assets/node_modules/.installed

.PHONY: nodejs
nodejs:
	@test "$$(node --version)" = v22.23.5 && test "$$(npm --version)" = 10.9.9 || { \
		echo "Required: Node 22.23.5 with bundled npm 10.9.9. Install from https://nodejs.org/dist/v22.23.5/ and prepend its bin directory to PATH." >&2; exit 1; }

$(NPM_INSTALLED): ui/assets/package.json ui/assets/package-lock.json | nodejs
	cd ui/assets && npm ci --omit=dev
	touch $@

ui/assets/main.css: $(NPM_INSTALLED) ui/assets/main.in.css ui/assets/tailwind.config.js $(J2_FILES)
	cd ui/assets && ./node_modules/.bin/tailwindcss -m -i ./main.in.css -o ./main.css
	touch $@

ui/assets/main.css.gz: ui/assets/main.css
	gzip -n -c $< > $@.tmp && mv $@.tmp $@

ui/assets/main.js: $(NPM_INSTALLED) $(JS_FILES)
	cd ui/assets && ./node_modules/.bin/esbuild main.in.js \
		--bundle --format=esm --outfile=main.js

ui/assets/main.js.gz: ui/assets/main.js
	gzip -n -c $< > $@.tmp && mv $@.tmp $@

.SECONDARY: ui/assets/main.css ui/assets/main.js

.PHONY: assets
assets: nodejs ui/assets/main.css.gz ui/assets/main.js.gz

.PHONY: clean
clean:: clean-assets

.PHONY: clean-assets
clean-assets:
	rm -f ui/assets/*.gz ui/assets/main.js \
		ui/assets/main.css ui/assets/main.css.map

.PHONY: clean-mock-db
clean-mock-db:
	rm -f test/data/db/{img,vm}/*.json

.PHONY: fmt-js
fmt-js: $(NPM_INSTALLED)
	cd ui/assets && npm run fmt

.PHONY: lint-js fmt-check test-delivery test-features
lint-js: $(NPM_INSTALLED)
	cd ui/assets && npm run lint

fmt-check: | $(CARGO_EXEC)
	$(CARGO) fmt --all -- --check

test-delivery: $(NPM_INSTALLED)
	node --test test/build.test.cjs test/mock-vmadm.test.cjs test/delivery.test.cjs test/delivery-wrappers.test.cjs test/provision-payload.test.cjs test/settings/mock-settings.test.cjs

test-features: assets | $(CARGO_EXEC)
	$(CARGO) test --locked -p smartos_shared --lib settings::tests
	$(CARGO) test --locked -p smartos_ui_executor --test storage --test settings --test security
	$(CARGO) test --locked -p smartos_ui --lib endpoints::storage::tests
	$(CARGO) test --locked -p smartos_ui --lib endpoints::settings::tests
	$(CARGO) test --locked -p smartos_ui --lib endpoints::lifecycle::tests
	node --test test/mock-vmadm.test.cjs test/settings/mock-settings.test.cjs

.PHONY: all
all: release_build

.PHONY: release_build
release_build: assets $(RS_FILES) | $(CARGO_EXEC)
	$(CARGO) build --locked --release

.PHONY: debug
debug: assets $(RS_FILES) | $(CARGO_EXEC)
	$(CARGO) build --locked

.PHONY: fmt
fmt: | $(CARGO_EXEC)
	$(CARGO) fmt --all

.PHONY: clippy
clippy: assets | $(CARGO_EXEC)
	$(CARGO) clippy --locked --all-targets -- -D warnings

.PHONY: version
version:
	@$(CARGO) metadata --locked --format-version 1 --offline

.PHONY: license-check
license-check: | $(CARGO_EXEC)
	$(CARGO) install cargo-license
	$(CARGO) license

.PHONY: update
update: | $(CARGO_EXEC)
	$(CARGO) update

.PHONY: doc
doc: | $(CARGO_EXEC)
	$(CARGO) doc --locked --open

.PHONY: devrun
devrun: debug
	./tools/devrun.sh

.PHONY: check
check:: assets fmt-check lint-js clippy

.PHONY: test
test: assets test-delivery | $(CARGO_EXEC)
	$(CARGO) test --locked

.PHONY: release
release: all
	@echo "Building $(NAME)-$(STAMP).tar.gz"

	# Executables
	@mkdir -p $(RELSTAGEDIR)/root/opt/smartos/ui/bin

	cp -p $(CARGO_TARGET_DIR)/release/smartos_ui \
		$(RELSTAGEDIR)/root/opt/smartos/ui/bin/ui

	cp -p $(CARGO_TARGET_DIR)/release/smartos_ui_executor \
		$(RELSTAGEDIR)/root/opt/smartos/ui/bin/executor

	cp -p $(TOP)/tools/ui.sh \
		$(RELSTAGEDIR)/root/opt/smartos/ui/bin

	@mkdir -p $(RELSTAGEDIR)/root/opt/smartdc/bin

	cp -p $(TOP)/tools/uiadm.sh \
		$(RELSTAGEDIR)/root/opt/smartdc/bin/uiadm

	# Chroot
	@mkdir -p $(RELSTAGEDIR)/root/var/svc/manifest/site

	# SMF Manifests
	cp -p $(TOP)/smf/manifests/smartos-ui.xml \
		$(RELSTAGEDIR)/root/var/svc/manifest/site

	cp -p $(TOP)/smf/manifests/smartos-ui-executor.xml \
		$(RELSTAGEDIR)/root/var/svc/manifest/site

	cd $(RELSTAGEDIR) && $(TAR) -I pigz -cf \
		$(TOP)/$(NAME)-$(STAMP).tar.gz root
	cd $(TOP) && digest=$$(openssl dgst -sha256 $(NAME)-$(STAMP).tar.gz) && \
		printf '%s  %s\n' "$${digest##* }" "$(NAME)-$(STAMP).tar.gz" \
		> $(NAME)-$(STAMP).tar.gz.sha256.tmp && \
		mv $(NAME)-$(STAMP).tar.gz.sha256.tmp $(NAME)-$(STAMP).tar.gz.sha256

	@rm -rf $(RELSTAGEDIR)

.PHONY: publish publish-artifacts
publish: release

# The inherited prepublish writes latest-build-stamp; copy complete artifacts first.
prepublish: publish-artifacts
publish-artifacts: release
	mkdir -p $(ENGBLD_BITS_DIR)/$(NAME)
	cp -p $(TOP)/$(NAME)-$(STAMP).tar.gz.sha256 \
		$(ENGBLD_BITS_DIR)/$(NAME)
	cp -p $(TOP)/$(NAME)-$(STAMP).tar.gz \
		$(ENGBLD_BITS_DIR)/$(NAME)
	cp -p $(TOP)/tools/uiadm.sh $(ENGBLD_BITS_DIR)/$(NAME)

include ./deps/eng/tools/mk/Makefile.deps
include ./deps/eng/tools/mk/Makefile.targ
# Keep toolchain bootstrap separate from the inherited unlocked/mutating check.
include ./tools/rust-bootstrap.mk

