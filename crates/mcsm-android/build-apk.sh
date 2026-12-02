#!/usr/bin/env bash
# Construit l'APK de MCSM mobile (CachyOS / Arch, ou toute distribution Linux x86_64).
#
#   crates/mcsm-android/build-apk.sh             # construit target/release/apk/mcsm.apk
#   crates/mcsm-android/build-apk.sh --install   # … puis l'installe sur le téléphone branché (adb)
#
# Au premier lancement, le script télécharge le SDK et le NDK Android dans
# ~/.local/share/mcsm/android-sdk (≈ 3 Go) et crée une clé de signature dans
# ~/.config/mcsm/android/. Garde cette clé : sans elle, une nouvelle version de l'APK ne
# pourra pas s'installer par-dessus l'ancienne (il faudrait désinstaller l'application).
set -euo pipefail

SDK="${ANDROID_HOME:-$HOME/.local/share/mcsm/android-sdk}"
NDK_VERSION="26.3.11579264"   # NDK r26d
PLATFORM="34"
BUILD_TOOLS="34.0.0"
CMDLINE_TOOLS="11076708"
KEY_DIR="${MCSM_KEY_DIR:-$HOME/.config/mcsm/android}"
KEYSTORE="$KEY_DIR/release.jks"
PASSFILE="$KEY_DIR/release.pass"

install=false
for arg in "$@"; do
    case "$arg" in
        --install) install=true ;;
        -h | --help) sed -n '2,10p' "$0"; exit 0 ;;
        *) echo "option inconnue : $arg" >&2; exit 2 ;;
    esac
done

need() {
    command -v "$1" >/dev/null || { echo "✗ $1 introuvable — $2" >&2; exit 1; }
}
need rustup "sudo pacman -S rustup && rustup default stable"
need cargo "sudo pacman -S rustup && rustup default stable"
need java "sudo pacman -S jdk21-openjdk"
need keytool "fourni par le JDK (sudo pacman -S jdk21-openjdk)"
need unzip "sudo pacman -S unzip"
need curl "sudo pacman -S curl"

crate_dir="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$crate_dir/../.." && pwd)"

# ---------------------------------------------------------------- 1. SDK et NDK Android
sdkmanager="$SDK/cmdline-tools/latest/bin/sdkmanager"
if [[ ! -x "$sdkmanager" ]]; then
    echo "→ Téléchargement des outils Android en ligne de commande…"
    tmp="$(mktemp -d)"
    trap 'rm -rf "$tmp"' EXIT
    curl -fL --progress-bar -o "$tmp/tools.zip" \
        "https://dl.google.com/android/repository/commandlinetools-linux-${CMDLINE_TOOLS}_latest.zip"
    unzip -q "$tmp/tools.zip" -d "$tmp"
    mkdir -p "$SDK/cmdline-tools"
    rm -rf "$SDK/cmdline-tools/latest"
    mv "$tmp/cmdline-tools" "$SDK/cmdline-tools/latest"
fi
if [[ ! -d "$SDK/ndk/$NDK_VERSION" || ! -d "$SDK/platforms/android-$PLATFORM" \
      || ! -d "$SDK/build-tools/$BUILD_TOOLS" ]]; then
    echo "→ Licences du SDK Android (acceptées pour toi, lis-les sur developer.android.com) :"
    yes | "$sdkmanager" --sdk_root="$SDK" --licenses >/dev/null || true
    echo "→ Installation du NDK, des build-tools et de la plateforme Android $PLATFORM…"
    "$sdkmanager" --sdk_root="$SDK" \
        "platform-tools" "platforms;android-$PLATFORM" "build-tools;$BUILD_TOOLS" "ndk;$NDK_VERSION"
fi
export ANDROID_HOME="$SDK"
export ANDROID_NDK_ROOT="$SDK/ndk/$NDK_VERSION"
unset ANDROID_SDK_ROOT ANDROID_NDK_HOME

# ---------------------------------------------------------------- 2. Rust
rustup target add aarch64-linux-android
if ! command -v cargo-apk >/dev/null; then
    echo "→ Installation de cargo-apk…"
    cargo install cargo-apk --locked
fi

# ---------------------------------------------------------------- 3. Clé de signature
if [[ ! -f "$KEYSTORE" ]]; then
    echo "→ Création de la clé de signature ($KEYSTORE)…"
    mkdir -p "$KEY_DIR"
    chmod 700 "$KEY_DIR"
    (umask 077 && head -c 32 /dev/urandom | base64 | tr -dc 'A-Za-z0-9' | head -c 32 > "$PASSFILE")
    pass="$(cat "$PASSFILE")"
    keytool -genkeypair -keystore "$KEYSTORE" -storetype PKCS12 -alias mcsm \
        -storepass "$pass" -keypass "$pass" -keyalg RSA -keysize 4096 -validity 10000 \
        -dname "CN=MCSM mobile" >/dev/null
    chmod 600 "$KEYSTORE"
fi
export CARGO_APK_RELEASE_KEYSTORE="$KEYSTORE"
CARGO_APK_RELEASE_KEYSTORE_PASSWORD="$(cat "$PASSFILE")"
export CARGO_APK_RELEASE_KEYSTORE_PASSWORD

# ---------------------------------------------------------------- 4. Construction
echo "→ Compilation (aarch64, release)…"
(cd "$crate_dir" && cargo apk build --release --lib)
apk="$root/target/release/apk/mcsm.apk"
[[ -f "$apk" ]] || { echo "✗ APK introuvable ($apk)" >&2; exit 1; }
echo "✓ APK prêt : $apk ($(du -h "$apk" | cut -f1))"

if $install; then
    adb="$SDK/platform-tools/adb"
    echo "→ Installation sur le téléphone (active le débogage USB)…"
    "$adb" install -r "$apk"
fi
