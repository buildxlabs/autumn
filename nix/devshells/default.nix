{
  pkgs,
  crucibleLib,
  rustToolchain,
  nodeToolchain,
  forge,
}:
let
  inherit (pkgs.stdenv.hostPlatform) isDarwin isLinux;

  # GPUI's Linux backends: fontconfig and freetype for text, xkbcommon for
  # keymaps, Wayland and X11/xcb for windows, Vulkan for wgpu. The build
  # finds them through pkg-config; wgpu and the Wayland client also dlopen
  # them at run time, hence LD_LIBRARY_PATH below.
  linuxGuiLibs = with pkgs; [
    fontconfig
    freetype
    libxkbcommon
    wayland
    libxcb
    libx11
    vulkan-loader
  ];
in
crucibleLib.toolchain {
  # Rust. The channel's own cargo (`rustToolchain.stock`), paired with the
  # experimental Forge wrapper; `rust-analyzer` and `RUST_SRC_PATH` come along.
  rust = rustToolchain;
  inherit forge;

  # Node.js + pnpm + Vite+, pinned from package.json (`packageManager = "pnpm@12"`).
  node = nodeToolchain;
  nodeBin = true;

  packages = with pkgs; [
    openssl
    pkg-config
    bacon
    cargo-deny
    cargo-machete
    cargo-nextest
    taplo

    # Markdown formatting is Oxfmt via `vp fmt`. typos catches misspellings
    # in prose and comments; it is a Rust binary, so no extra runtime.
    typos

    just
    nixfmt
  ];

  # Leave buildInputs empty on Darwin so Nix does not pull its SDK into the
  # shell; xcrun should use the host's toolchain.
  shellAttrs.buildInputs = pkgs.lib.optionals isLinux linuxGuiLibs;

  # OpenSSL crates (openssl-sys, native-tls) find the store build without
  # pkg-config having to guess. `pkgs.openssl` is the bin output, so name the
  # dev (headers, pkg-config) and out (libraries) outputs explicitly.
  env = {
    OPENSSL_DIR = "${pkgs.openssl.dev}";
    OPENSSL_LIB_DIR = "${pkgs.openssl.out}/lib";
    OPENSSL_INCLUDE_DIR = "${pkgs.openssl.dev}/include";
    PKG_CONFIG_PATH = "${pkgs.openssl.dev}/lib/pkgconfig";
  }
  // pkgs.lib.optionalAttrs isLinux {
    LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath linuxGuiLibs;
  };

  shellHook = ''
    ${pkgs.lib.optionalString isDarwin ''
      # Keep the linker on the host SDK rather than a Nix-injected one.
      unset DEVELOPER_DIR
      unset SDKROOT
      if [ -x /usr/bin/xcrun ]; then
        # Exporting SDKROOT stops rustc from probing with Nix's xcrun shim,
        # which cannot find modern macOS SDKs.
        SDKROOT="$(/usr/bin/xcrun --sdk macosx --show-sdk-path 2>/dev/null || true)"
        if [ -n "$SDKROOT" ]; then export SDKROOT; fi
      fi
    ''}

    # Nix's Darwin stdenv adds an old xcbuild `xcrun` shim that cannot find
    # modern SDKs. Drop it so the host /usr/bin/xcrun is used instead.
    export PATH="$(printf '%s' "$PATH" | tr ':' '\n' | grep -v -- '-xcbuild-.*-xcrun' | paste -s -d ':')"

    echo "Autumn dev environment"
    echo "  rust:  $(cargo --version)"
    echo "  forge: $(forge --version 2>/dev/null | head -n 1 || echo 'not available')"
    echo "  pnpm:  $(pnpm --version)"
    echo "  vite+: $(vp --version 2>/dev/null | head -n 1 || echo 'not installed')"
  '';
}
