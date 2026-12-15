# Forge is a drop-in `cargo` that compiles Rust with its own codegen backend
# instead of LLVM and shares compiled crates through a content-addressed store.
#
# The forge flake's package is not used here: it builds the backend against
# forge's own pinned nightly, while this workspace builds with the 1.100.1 that
# crucible pins, and a backend only loads into the exact rustc it was compiled
# against. The release archive ships a 1.100.1 backend, so fetch that archive
# and point it at crucible's rustc.
{
  pkgs,
  rustToolchain,
}:
let
  version = "0.2.1";

  # The release the backend must match. Keep it in step with the resolved
  # `rust-toolchain.toml` channel: forge v0.2.1 ships 1.100.1, 1.99.1 and
  # nightly-2026-11-13 only, so a 1.100.2 bump makes forge unusable until its
  # next release (the wrapper below says so instead of failing obscurely).
  rustcRelease = "1.100.1";

  # Where the archive keeps that release's backend. The archive root is the
  # release `manifest.json` names as `rustc_toolchain`; the others are siblings.
  backendPath =
    {
      "1.100.1" = "backend";
      "1.99.1" = "backend/1.99.1";
      "nightly-2026-11-13" = "backend/nightly-2026-11-13";
    }
    .${rustcRelease} or (throw "nix/lib/forge.nix: forge ${version} ships no ${rustcRelease} backend");

  targets = {
    aarch64-darwin = {
      triple = "aarch64-apple-darwin";
      sha256 = "cf33eab8d4299fc9529e4c20165ac5b6ed4c8d30de25bd7bf536dbe3be1e2938";
    };
    aarch64-linux = {
      triple = "aarch64-unknown-linux-gnu";
      sha256 = "41705071d504c57228c2a0da7f0bfe19184d27ab6843bf226d203a027e2e4076";
    };
    x86_64-linux = {
      triple = "x86_64-unknown-linux-gnu";
      sha256 = "c0ef07cbb359d02af875eb5a8d3506b49740d61c0268fc78add5ac572efb0c6d";
    };
  };

  inherit (pkgs.stdenv.hostPlatform) isDarwin system;

  target = targets.${system} or (throw "forge: no ${version} release archive for ${system}");
  plugin = "librustc_codegen_forge.${if isDarwin then "dylib" else "so"}";

  src = pkgs.fetchurl {
    url = "https://github.com/0xtlt/forge/releases/download/v${version}/forge-v${version}-${target.triple}.tar.gz";
    inherit (target) sha256;
  };
in
pkgs.stdenvNoCC.mkDerivation {
  pname = "forge";
  inherit version src;

  # The archive unpacks `bin/`, `backend/` and the licences side by side, so it
  # has no single top-level directory for the default unpack phase to enter.
  unpackPhase = "tar xzf $src";
  sourceRoot = ".";
  dontConfigure = true;
  dontBuild = true;

  installPhase = ''
    runHook preInstall
    mkdir -p $out/bin $out/libexec $out/backend
    # The wrapper below owns `bin/forge`; keep the binary beside it.
    install -m755 bin/forge $out/libexec/forge
    install -m644 ${backendPath}/${plugin} $out/backend/${plugin}
    install -m644 manifest.json $out/backend/manifest.json

    # forge only trusts a backend whose marker matches the rustc it is loaded
    # into; the archive carries none, and `forge doctor` warns without it.
    {
      "${rustToolchain}/bin/rustc" -vV
      echo "toolchain: ${rustcRelease}"
    } > $out/backend/librustc_codegen_forge.rustc-version

    cat > $out/bin/forge <<'WRAPPER'
    #!/bin/sh
    # Refuse to run when the shell's rustc is not the release this backend was
    # built for. Forge would either error out cryptically or fall back to LLVM
    # for everything, which hides the fact that nothing is being accelerated.
    export FORGE_CARGO='${rustToolchain}/bin/cargo'
    export FORGE_RUSTC='${rustToolchain}/bin/rustc'
    export FORGE_BACKEND='${placeholder "out"}/backend/${plugin}'

    # `rustc --version` is "rustc <release> (<hash> <date>)"; strip the command
    # name and everything from the first space after the release. No `sed`, so
    # the wrapper does not depend on PATH beyond /bin/sh.
    version="$("$FORGE_RUSTC" --version)"
    release="''${version#rustc }"
    release="''${release%% *}"
    if [ "$release" != '${rustcRelease}' ]; then
      echo "forge: this backend is built for rustc ${rustcRelease}, this shell has $release." >&2
      echo "forge: use cargo, or point nix/lib/forge.nix at a forge release with a $release backend." >&2
      exit 1
    fi

    exec '${placeholder "out"}/libexec/forge' "$@"
    WRAPPER
    chmod +x $out/bin/forge
    runHook postInstall
  '';

  meta = {
    description = "Drop-in Rust compiler backend and shared build cache (zero LLVM)";
    homepage = "https://forge.prismsdk.dev/";
    license = with pkgs.lib.licenses; [
      mit
      asl20
    ];
    mainProgram = "forge";
  };
}
