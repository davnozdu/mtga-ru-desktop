#!/usr/bin/env bash
# Установка MTGA RU Native (Decky Loader plugin) на SteamOS в 1 клик.
# Использование:
#   curl -fsSL https://raw.githubusercontent.com/davnozdu/mtga-ru-desktop/main/scripts/install_steamos.sh | bash
# или локально:
#   bash install_steamos.sh [mtga-ru-steamos-decky.zip]
set -euo pipefail

REPO="davnozdu/mtga-ru-desktop"
PLUGIN_NAME="mtga-ru-decky"
PLUGINS_DIR="${HOME}/homebrew/plugins"
TARGET_DIR="${PLUGINS_DIR}/${PLUGIN_NAME}"

echo "=== MTGA RU Native — установка на SteamOS ==="
if [ ! -d "${PLUGINS_DIR}" ]; then
    echo "Ошибка: не найдена папка ${PLUGINS_DIR}. Сначала установите Decky Loader (https://decky.xyz)."
    exit 1
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT

ZIP_FILE="${1:-}"
# Запуск из комплекта mtga-ru-steamos-kit.zip: плагин лежит рядом со скриптом
SELF="${BASH_SOURCE[0]:-}"
if [ -z "${ZIP_FILE}" ] && [ -f "${SELF}" ]; then
    NEAR="$(cd "$(dirname "${SELF}")" && pwd)/mtga-ru-steamos-decky.zip"
    if [ -f "${NEAR}" ]; then ZIP_FILE="${NEAR}"; fi
fi
if [ -z "${ZIP_FILE}" ] || [ ! -f "${ZIP_FILE}" ]; then
    ZIP_FILE="${TMP_DIR}/mtga-ru-steamos-decky.zip"
    echo "Скачиваю последний релиз ${REPO}..."
    curl -fL "https://github.com/${REPO}/releases/latest/download/mtga-ru-steamos-decky.zip" -o "${ZIP_FILE}"
fi

unzip -q "${ZIP_FILE}" -d "${TMP_DIR}/unpacked"
sudo rm -rf "${TARGET_DIR}"
if [ -d "${TMP_DIR}/unpacked/${PLUGIN_NAME}" ]; then
    sudo mv "${TMP_DIR}/unpacked/${PLUGIN_NAME}" "${TARGET_DIR}"
else
    sudo mkdir -p "${TARGET_DIR}"
    sudo mv "${TMP_DIR}/unpacked/"* "${TARGET_DIR}/"
fi
sudo chmod -R a+rX "${TARGET_DIR}"
sudo chmod +x "${TARGET_DIR}/bin/mtga-ru"

if systemctl is-active --quiet plugin_loader 2>/dev/null; then
    sudo systemctl restart plugin_loader
fi

echo "Готово! Откройте Quick Access Menu (...) -> Decky -> MTGA RU Native -> «Пропатчить игру»."
