# MTGA RU Desktop — сверхбыстрый русификатор MTG Arena (SteamOS + macOS + Windows)

Единое нативное ядро на **Rust** (без BepInEx и XUnity.AutoTranslator) + клиенты под 3 операционные системы:
- **SteamOS (Steam Deck):** плагин для **Decky Loader** + нативный `winhttp.dll` (Proton) + встроенный веб-интерфейс по Wi-Fi (`:8738`).
- **macOS (Apple Silicon & Intel):** универсальный `MTGA RU.app` + `libmtga_ru.dylib` (`DYLD_INSERT_LIBRARIES`).
- **Windows (x64):** `mtga-ru.exe` + нативный `winhttp.dll`.

## Возможности (полный функционал Android-версии)
- **Максимальная скорость:** бинарный словарь `dict.bin` (`MTRU` v1, `mmap`), поиск O(1) за ~0.5 мкс, кэширование строк, линейные регулярки Rust `regex`.
- **Встроенный фикс кириллицы:** ставит фирменный `Font_*_RU_DynamicFallback` перед японским шрифтом в `TMP_FontAsset` / `TMP_Settings`.
- **Поддержка ваших архивов:** `.zip` (BepInEx / XUnity.AutoTranslator), `.txt`, `pack.json`, `dict.bin`, папки.
- **Пересборка словаря** (`dict.bin`) в 1 клик.
- **Доперевод нейросетью** (DeepSeek, Ollama Cloud, любой OpenAI-совместимый API, 1–4 потока, проверка рамки карты 3×38 символов, второй проход сокращения).
- **Поиск и ручная правка карт** по базам `Raw_CardDatabase_*.mtga`.
- **Валидатор перевода** (проверка плейсхолдеров, символов маны, тегов и длины).
- **Живой переключатель РУ ↔ EN** во время игры (из меню Decky или клавишей **F9**).
- **Кнопка «Пропатчить игру»** (автопоиск игры, бэкап старого BepInEx, настройка `WINEDLLOVERRIDES` в Steam).
- **Кнопка «Запустить игру»** и аргументы командной строки (`--patch`, `--launch`, `--import`, `--rebuild`, `--check-update`).
- **Кнопка «Проверить обновления»** (GitHub Releases `version.json` + проверка SHA-256).

## Установка на SteamOS (Steam Deck)
1. Скачайте `mtga-ru-steamos-decky.zip` из [Releases](https://github.com/davnozdu/mtga-ru-desktop/releases/latest) и установите в Decky Loader (*Developer Mode → Install Plugin from ZIP*), **или** выполните в Desktop Mode:
   ```bash
   curl -fsSL https://raw.githubusercontent.com/davnozdu/mtga-ru-desktop/main/scripts/install_steamos.sh | bash
   ```
2. Откройте Quick Access Menu (`...`) → **Decky** → **MTGA RU Native** → **«⚡ Пропатчить игру»**.
3. Импортируйте архив перевода из `Downloads` или с телефона/ПК через `http://<IP-SteamDeck>:8738`.

## Установка на macOS и Windows
- **macOS:** скачайте `mtga-ru-macos.zip`, перетащите `MTGA RU.app` в `/Applications`, запустите → **«Пропатчить игру»** → **«Запустить игру»**.
- **Windows:** скачайте `mtga-ru-windows-x64.zip`, распакуйте, запустите `mtga-ru.exe` → **«Пропатчить игру»** → **«Запустить игру»**.

## Лицензия
MIT
