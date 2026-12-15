#!/bin/sh
# Портативная версия для Linux x86_64: dist/mtga-ru-linux-x64.tar.gz
# Статический бинарник (musl) — запускается на любом дистрибутиве без зависимостей.
# Нужны: rustup target x86_64-unknown-linux-musl, musl-tools; winhttp.dll — агент для игры под
# Proton (собирается в Windows-задаче CI), путь к нему — первым аргументом.
set -e
cd "$(dirname "$0")/.."
DLL=${1:-decky-plugin/bin/winhttp.dll}
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cargo build --release -p mtga-ru-app --target x86_64-unknown-linux-musl
D=dist/mtga-ru-linux-x64
rm -rf "$D" dist/mtga-ru-linux-x64.tar.gz
mkdir -p "$D/data"
cp target/x86_64-unknown-linux-musl/release/mtga-ru "$D/mtga-ru"
cp "$DLL" "$D/winhttp.dll"
cp assets/icon/icon-512.png "$D/mtga-ru.png"
cat > "$D/data/README.txt" <<TXT
Здесь хранятся настройки, переводы и словари MTGA RU (портативный режим).
Удалите эту папку — и программа будет хранить данные в ~/.config/mtga-ru.
TXT
cat > "$D/install-menu-entry.sh" <<'SH'
#!/bin/sh
# Добавляет MTGA RU в меню приложений (ярлык указывает на эту папку).
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$HOME/.local/share/applications"
cat > "$HOME/.local/share/applications/mtga-ru.desktop" <<DESK
[Desktop Entry]
Type=Application
Name=MTGA RU
Comment=Русификатор MTG Arena
Exec="$HERE/mtga-ru"
Icon=$HERE/mtga-ru.png
Terminal=false
Categories=Game;Utility;
DESK
echo "Готово: MTGA RU в меню приложений."
SH
chmod +x "$D/mtga-ru" "$D/install-menu-entry.sh"
cat > "$D/README.txt" <<TXT
MTGA RU $VERSION — портативная версия для Linux (x86_64)

Запуск: ./mtga-ru — откроется страница управления в браузере (http://127.0.0.1:8738).
Ярлык в меню: ./install-menu-entry.sh
Игра (Steam, Proton) находится автоматически; «Установить патч» кладёт winhttp.dll в папку игры
и прописывает параметры запуска Steam. Все данные — в папке data рядом с программой.
Steam Deck в игровом режиме: удобнее плагин Decky (mtga-ru-steamos-decky.zip).
TXT
(cd dist && tar czf mtga-ru-linux-x64.tar.gz mtga-ru-linux-x64)
ls -l dist/mtga-ru-linux-x64.tar.gz
