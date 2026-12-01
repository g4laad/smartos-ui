# Reuse engineering toolchain installation without its unlocked check recipes.
ifeq ($(SMARTOS_RUST_BOOTSTRAP),1)
NAME = smartos-ui
RUST_TOOLCHAIN = 1.75.0
include ./deps/eng/tools/mk/Makefile.defs
include ./deps/eng/tools/mk/Makefile.rust.defs
include ./deps/eng/tools/mk/Makefile.rust.targ
else
.PHONY: rust-fetch
rust-fetch:
	$(MAKE) -f tools/rust-bootstrap.mk SMARTOS_RUST_BOOTSTRAP=1 rust-fetch

$(CARGO_EXEC):
	$(MAKE) rust-fetch
endif
