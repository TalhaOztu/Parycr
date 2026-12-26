#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ANDROID_HOME="${ANDROID_HOME:-/opt/android-sdk}"
API_LEVEL="${PARYCR_ANDROID_API:-35}"
BUILD_TOOLS="${PARYCR_BUILD_TOOLS:-35.0.0}"

ANDROID_JAR="${ANDROID_HOME}/platforms/android-${API_LEVEL}/android.jar"
D8_BIN="${ANDROID_HOME}/build-tools/${BUILD_TOOLS}/d8"

if [[ ! -f "${ANDROID_JAR}" ]]; then
    echo "error: missing ${ANDROID_JAR}" >&2
    exit 1
fi
if [[ ! -x "${D8_BIN}" ]]; then
    echo "error: missing ${D8_BIN}" >&2
    exit 1
fi

BUILD_DIR="${SCRIPT_DIR}/build"
CLASSES_DIR="${BUILD_DIR}/classes"
DEX_TMP_DIR="${BUILD_DIR}/dex"
OUT_DEX="${BUILD_DIR}/parycr-server.dex"

rm -rf "${CLASSES_DIR}" "${DEX_TMP_DIR}"
mkdir -p "${CLASSES_DIR}" "${DEX_TMP_DIR}"

mapfile -t JAVA_FILES < <(find "${SCRIPT_DIR}/src/main/java" -name '*.java' | sort)
if [[ ${#JAVA_FILES[@]} -eq 0 ]]; then
    echo "error: no Java sources found" >&2
    exit 1
fi

javac --release 11 -Xlint:unchecked -cp "${ANDROID_JAR}" -d "${CLASSES_DIR}" "${JAVA_FILES[@]}"
mapfile -t CLASS_FILES < <(find "${CLASSES_DIR}" -name '*.class' | sort)
"${D8_BIN}" --min-api 30 --lib "${ANDROID_JAR}" --output "${DEX_TMP_DIR}" "${CLASS_FILES[@]}"
mv "${DEX_TMP_DIR}/classes.dex" "${OUT_DEX}"
echo "built ${OUT_DEX}"
