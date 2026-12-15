# Нативный агент для macOS (Apple Silicon)

MTG Arena для macOS собрана на IL2CPP (`GameAssembly.dylib`, arm64). Rust-агент (`crates/mtga-ru-agent`)
работает с Mono и нужен только для Windows/Wine. Для Mac используется тот же C++-агент, что и в
Android-лаунчере (`davnozdu/mtga-ru-launcher`, папка `native/`): одно ядро словаря и одни хуки
`TMPro.TMP_Text`. Здесь лежит его копия. Исходным считается вариант в лаунчере, правки переносите туда же.

Сборка: `./build_mac.sh` → `out/libmtga_ru.dylib` (arm64, ad-hoc подпись).
Приложение запускает игру с `DYLD_INSERT_LIBRARIES=<runtime>/libmtga_ru.dylib` и
`MTGA_RU_DIR=<runtime>`. Лог агента: `<runtime>/mtga_ru.log`.
