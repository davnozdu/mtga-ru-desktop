#!/bin/bash
# Сборка winhttp.dll (Windows / Proton) на macOS или Linux через zig, без mingw.
# В конце проверяет, что DLL экспортирует все функции winhttp: без них игра падает на старте.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${1:-$ROOT/decky-plugin/bin/winhttp.dll}"
TARGET=x86_64-pc-windows-gnu
TDIR="${CARGO_TARGET_DIR:-$ROOT/target}"
WRAP="$(mktemp -d)"
trap 'rm -rf "$WRAP"' EXIT

cat > "$WRAP/x86_64-w64-mingw32-gcc" <<'W'
#!/bin/bash
# cc-rs и rustc вызывают mingw-gcc; zig не знает его ключей цели и сам даёт CRT и libgcc
a=()
for x in "$@"; do
  case "$x" in
    --target=*) ;;
    -Wl,*.def) a+=("${x#-Wl,}") ;;  # список экспорта: без него игра не найдёт функции winhttp
    -Wl,-Bdynamic|-l:libpthread.a|-lmsvcrt|-lmingwex|-lmingw32|-lgcc|-nodefaultlibs) ;;
    -lgcc_eh) a+=("-lunwind") ;;
    *) a+=("$x") ;;
  esac
done
exec zig cc -target x86_64-windows-gnu "${a[@]}"
W
printf '#!/bin/sh\nexec zig ar "$@"\n' > "$WRAP/x86_64-w64-mingw32-ar"
printf '#!/bin/sh\nexec zig dlltool "$@"\n' > "$WRAP/x86_64-w64-mingw32-dlltool"
chmod +x "$WRAP"/*

cd "$ROOT"
PATH="$WRAP:$PATH" CARGO_TARGET_DIR="$TDIR" \
CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$WRAP/x86_64-w64-mingw32-gcc" \
  cargo build --release -p mtga-ru-agent --target "$TARGET"

python3 - "$TDIR/$TARGET/release/mtga_ru.dll" crates/mtga-ru-agent/src/proxy_win.rs <<'P'
import re, struct, sys
d = open(sys.argv[1], 'rb').read()
e = struct.unpack_from('<I', d, 60)[0]
n, osz = struct.unpack_from('<H', d, e + 6)[0], struct.unpack_from('<H', d, e + 20)[0]
o = e + 24
S = [struct.unpack_from('<8sIIII', d, o + osz + 40 * i) for i in range(n)]
r = lambda v: next(v - s[2] + s[4] for s in S if s[2] <= v < s[2] + max(s[1], s[3]))
a = r(struct.unpack_from('<I', d, o + 112)[0])
cnt, tab = struct.unpack_from('<I', d, a + 24)[0], r(struct.unpack_from('<I', d, a + 32)[0])
z = lambda q: d[q:d.index(b'\0', q)].decode()
have = {z(r(struct.unpack_from('<I', d, tab + 4 * i)[0])) for i in range(cnt)}
src = open(sys.argv[2], encoding='utf-8').read()
want = set(re.findall(r'WinHttp\w+', src[src.index('winhttp_exports!(\n    WinHttp'):]))
miss = sorted(want - have)
if miss or len(want) < 40:
    sys.exit(f'ОШИБКА: DLL не экспортирует {len(miss)} функций winhttp: {miss[:5]}…')
print(f'экспорт winhttp: {len(want)} из {len(want)}, всего имён {cnt}')
P
cp "$TDIR/$TARGET/release/mtga_ru.dll" "$OUT"
echo "готово: $OUT"
