#!/usr/bin/env sh
# Preparation for the browser host.
#
# Sourced by `crates/ferrocad_web_gpui/run.sh` and by the `wasm` CI job. It
# provides the three things a wasm32 build needs and should not duplicate:
#
#   1. wasi-sdk 33, the clang/wasm-ld toolchain, from upstream and pinned by
#      SHA-256 (no container image, no third-party wrapper);
#   2. FerroCAD's `occt-dist` wasm OCCT prefix, from the pinned GitHub release
#      and verified against its manifest;
#   3. the wasm-bindgen CLI at exactly the version `Cargo.lock` pins.
#
# The caller must be at the repository root and own `set -e`; these functions
# assume it.
#
# Functions:
#   prepare_wasm_toolchain  fetch wasi-sdk and export CC/CXX/CFLAGS/CXXFLAGS/
#                           AR/CXXSTDLIB and the wasm32 rustflags
#   prepare_wasm_kernel     fetch and verify the OCCT prefix into $KERNEL
#   prepare_wasm_bindgen    fetch the wasm-bindgen CLI into $BINDGEN
#
# Variables set for the caller:
#   WASI_SDK     the toolchain root
#   SYSROOT      its wasi-libc sysroot
#   OCCT_RELEASE the pinned occt-dist release
#   KERNEL       the OCCT prefix, also what `OCCT_WASM_ROOT` must point at
#   BINDGEN      the wasm-bindgen CLI

WASI_SDK_VERSION='33.0'
WASI_SDK_BASE_URL='https://github.com/WebAssembly/wasi-sdk/releases/download/wasi-sdk-33'
WASI_SDK_DIR='target/wasi-sdk'

# Pinned by tag rather than `latest`, so a newer OCCT release cannot quietly
# change what this checkout links, and by the artifact hash the release
# manifest records. Bump all three together with `occt-dist`'s `occt.lock`.
OCCT_RELEASE='v8.0.2-r4'
export OCCT_RELEASE
OCCT_ASSET='occt-8.0.2-wasm32-unknown-unknown-exnref-abi1.tar.gz'
OCCT_SHA256='f7153fd5365085881788dcaa64a9c0db2ba52303f7e9c992f30b40e569bf641e'
OCCT_MANIFEST='manifest-wasm-wasm32-unknown-unknown.json'
OCCT_NAME='occt-dist-8.0.2'
OCCT_BASE_URL="https://github.com/ferrocad/occt-dist/releases/download/$OCCT_RELEASE"

KERNEL=".occt-wasm/$OCCT_NAME"
export KERNEL
BINDGEN='target/wasm-bindgen/wasm-bindgen'

sha256_ok() {
    # $1 expected digest, $2 file
    if command -v sha256sum >/dev/null 2>&1; then
        echo "$1  $2" | sha256sum -c - >/dev/null
    else
        echo "$1  $2" | shasum -a 256 -c - >/dev/null
    fi
}

# wasi-sdk is the compiler *and* the sysroot OCCT was built against. Nothing
# else may provide clang here: the prefix's libc++ is modern-EH and the bridge
# must be compiled with the matching LLVM revision.
prepare_wasm_toolchain() {
    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64)
            asset="wasi-sdk-$WASI_SDK_VERSION-x86_64-linux.tar.gz"
            sha='0ba8b5bfaeb2adf3f29bab5841d76cf5318ab8e1642ea195f88baba1abd47bce'
            ;;
        Darwin-arm64)
            asset="wasi-sdk-$WASI_SDK_VERSION-arm64-macos.tar.gz"
            sha='85c997a2665ead91673b5bb88b7d0df3fc8900df3bfa244f720d478187bbdc78'
            ;;
        Darwin-x86_64)
            asset="wasi-sdk-$WASI_SDK_VERSION-x86_64-macos.tar.gz"
            sha='18f3f201ba9734e6a4455b0b6410690395a55e9ffa9f6f5066f66083a94b93b3'
            ;;
        *)
            echo "no pinned wasi-sdk for $(uname -s)-$(uname -m)." >&2
            echo "Install wasi-sdk $WASI_SDK_VERSION and set WASI_SDK to its root." >&2
            exit 1
            ;;
    esac

    if [ ! -x "$WASI_SDK_DIR/bin/clang++" ]; then
        echo "fetching wasi-sdk $WASI_SDK_VERSION ($asset) ..." >&2
        mkdir -p target
        curl -sSL -o "target/$asset" "$WASI_SDK_BASE_URL/$asset"
        sha256_ok "$sha" "target/$asset" || {
            echo "the $asset download does not match its pinned SHA-256" >&2
            exit 1
        }
        rm -rf "$WASI_SDK_DIR"
        mkdir -p "$WASI_SDK_DIR"
        tar xzf "target/$asset" -C "$WASI_SDK_DIR" --strip-components=1
        rm -f "target/$asset"
    fi

    WASI_SDK="$PWD/$WASI_SDK_DIR"
    SYSROOT="$WASI_SDK/share/wasi-sysroot"

    # The same defines OCCT itself was built with, so the bridge compiles
    # against the same feature set as the archives it links. The EH flags must
    # match too: without `-mllvm -wasm-use-legacy-eh=false` the bridge emits
    # legacy `try` for any inline OCCT function it instantiates (e.g. the weak
    # `TopoDS_Builder::MakeWire`), and Wasmtime then rejects the module.
    WASM_DEFINES='-D_WASI_EMULATED_PROCESS_CLOCKS -D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_MMAN -D_WASI_EMULATED_GETPID'
    WASM_EH='-fwasm-exceptions -fexceptions -mllvm -wasm-use-legacy-eh=false'

    export CC_wasm32_unknown_unknown="$WASI_SDK/bin/clang"
    export CXX_wasm32_unknown_unknown="$WASI_SDK/bin/clang++"
    export AR_wasm32_unknown_unknown="$WASI_SDK/bin/llvm-ar"
    export CFLAGS_wasm32_unknown_unknown="--target=wasm32-wasip1 --sysroot=$SYSROOT $WASM_EH $WASM_DEFINES"
    export CXXFLAGS_wasm32_unknown_unknown="--target=wasm32-wasip1 --sysroot=$SYSROOT $WASM_EH $WASM_DEFINES"
    export CXXSTDLIB=c++

    # Link flags are ours, not a wrapper image's: the prefix's modern-EH
    # archives come first, and the sysroot only supplies wasi-libc. The bridge's
    # build script adds `-lc++ -lc++abi -lunwind -lc` after the OCCT archives.
    export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="-L native=$PWD/$KERNEL/lib -L native=$SYSROOT/lib/wasm32-wasip1"

    if [ -n "${GITHUB_ENV:-}" ]; then
        {
            echo "WASI_SDK=$WASI_SDK"
            echo "SYSROOT=$SYSROOT"
            echo "CC_wasm32_unknown_unknown=$CC_wasm32_unknown_unknown"
            echo "CXX_wasm32_unknown_unknown=$CXX_wasm32_unknown_unknown"
            echo "AR_wasm32_unknown_unknown=$AR_wasm32_unknown_unknown"
            echo "CFLAGS_wasm32_unknown_unknown=$CFLAGS_wasm32_unknown_unknown"
            echo "CXXFLAGS_wasm32_unknown_unknown=$CXXFLAGS_wasm32_unknown_unknown"
            echo "CXXSTDLIB=$CXXSTDLIB"
            echo "CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS=$CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS"
        } >> "$GITHUB_ENV"
    fi
}

# The prebuilt wasm prefix. Idempotent.
prepare_wasm_kernel() {
    mkdir -p .occt-wasm
    export OCCT_WASM_ROOT="$PWD/$KERNEL"
    if [ -n "${GITHUB_ENV:-}" ]; then
        echo "OCCT_WASM_ROOT=$OCCT_WASM_ROOT" >> "$GITHUB_ENV"
    fi
    if [ -f "$KERNEL/lib/libTKernel.a" ] && [ -f "$KERNEL/manifest.json" ] &&
        [ "$(cat "$KERNEL/.occt-release" 2>/dev/null)" = "$OCCT_RELEASE" ]; then
        return 0
    fi

    echo "fetching FerroCAD's wasm OCCT prefix ($OCCT_RELEASE) ..." >&2
    curl -sSL -o ".occt-wasm/$OCCT_ASSET" "$OCCT_BASE_URL/$OCCT_ASSET"
    curl -sSL -o .occt-wasm/manifest.json "$OCCT_BASE_URL/$OCCT_MANIFEST"

    # Fail closed on any disagreement: the pinned hash, the release manifest and
    # the bytes on disk all have to name the same artifact, because the manifest
    # is what the loader reads.
    sha256_ok "$OCCT_SHA256" ".occt-wasm/$OCCT_ASSET" || {
        echo "the $OCCT_ASSET download does not match its pinned SHA-256" >&2
        exit 1
    }
    grep -q "\"sha256\": \"$OCCT_SHA256\"" .occt-wasm/manifest.json || {
        echo "$OCCT_MANIFEST does not describe $OCCT_SHA256" >&2
        exit 1
    }
    grep -q '"wasm_eh": "exnref"' .occt-wasm/manifest.json || {
        echo "$OCCT_MANIFEST is not a modern-EH (exnref) build" >&2
        exit 1
    }

    rm -rf "$KERNEL"
    mkdir -p "$KERNEL"
    tar xzf ".occt-wasm/$OCCT_ASSET" -C "$KERNEL"
    # Keep the manifest next to the prefix: the runtime reports the kernel's
    # version/flags from it, so a swapped prefix cannot claim another build.
    mv .occt-wasm/manifest.json "$KERNEL/manifest.json"
    printf '%s\n' "$OCCT_RELEASE" > "$KERNEL/.occt-release"
    rm -f ".occt-wasm/$OCCT_ASSET"

    [ -f "$KERNEL/lib/libTKFeat.a" ] || {
        echo "$KERNEL has no libTKFeat.a, so split_shape would not link" >&2
        exit 1
    }
}

# The wasm-bindgen CLI, at the version the lockfile pins (the CLI and the crate must
# match, or the glue's ABI check rejects the module). Idempotent.
prepare_wasm_bindgen() {
    mkdir -p target/wasm-bindgen
    version=$(awk '$0 == "name = \"wasm-bindgen\"" { found = 1 }
        found && /^version = / { gsub(/"/, "", $3); print $3; exit }' Cargo.lock)
    [ -n "$version" ] || {
        echo "could not read wasm-bindgen from Cargo.lock" >&2
        exit 1
    }

    if [ ! -x "$BINDGEN" ] || ! "$BINDGEN" --version 2>/dev/null | grep -q "$version"; then
        echo "fetching wasm-bindgen $version ..." >&2
        case "$(uname -s)-$(uname -m)" in
            Linux-x86_64) host=x86_64-unknown-linux-musl ;;
            Darwin-x86_64) host=x86_64-apple-darwin ;;
            Darwin-arm64) host=aarch64-apple-darwin ;;
            *)
                echo "no prebuilt wasm-bindgen for $(uname -s)-$(uname -m)." >&2
                echo "cargo install wasm-bindgen-cli --version $version --locked" >&2
                exit 1
                ;;
        esac
        base="wasm-bindgen-${version}-${host}"
        url="https://github.com/wasm-bindgen/wasm-bindgen/releases/download/${version}"
        curl -sSL -o "target/wasm-bindgen/${base}.tar.gz" "${url}/${base}.tar.gz"
        curl -sSL -o "target/wasm-bindgen/${base}.tar.gz.sha256sum" \
            "${url}/${base}.tar.gz.sha256sum"
        (cd target/wasm-bindgen && sed 's#gh-release/##' "${base}.tar.gz.sha256sum" \
            | { command -v sha256sum >/dev/null 2>&1 && sha256sum -c - || shasum -a 256 -c -; })
        tar xzf "target/wasm-bindgen/${base}.tar.gz" -C target/wasm-bindgen --strip-components=1
        rm -f "target/wasm-bindgen/${base}.tar.gz" "target/wasm-bindgen/${base}.tar.gz.sha256sum"
    fi
}
