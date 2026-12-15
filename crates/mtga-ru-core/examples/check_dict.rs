//! Проверка читателя dict.bin (им пользуется агент Windows/SteamOS): каждый ключ pack.json
//! должен переводиться в своё значение. `check_dict pack.json dict.bin`
use mtga_ru_core::dict::{Dict, TranslateResult};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let pack = mtga_ru_core::compiler::parse_pack_json(&std::fs::read_to_string(&a[1]).unwrap()).unwrap();
    let bin = std::fs::read(&a[2]).unwrap();
    let d = unsafe { Dict::open_raw(bin.as_ptr(), bin.len()) }.unwrap();
    let (mut ok, mut dynm, mut miss, mut wrong, mut skipped) = (0, 0, 0, 0, 0);
    let mut buf = Vec::new();
    for (k, v) in &pack {
        if k.starts_with("r:") || k.encode_utf16().count() > 1500 {
            skipped += 1;
            continue;
        }
        let ku: Vec<u16> = k.encode_utf16().collect();
        match d.translate(&ku, &mut buf) {
            TranslateResult::Dict(off) => {
                if String::from_utf16_lossy(d.pool_str(off)) == *v { ok += 1 } else {
                    wrong += 1;
                    if wrong <= 3 { eprintln!("не то значение: {:?}", k.chars().take(80).collect::<String>()) }
                }
            }
            TranslateResult::Dynamic(_) => dynm += 1,
            TranslateResult::None => {
                miss += 1;
                if miss <= 10 { eprintln!("не найдено ({} симв.): {:?} … {:?}", ku.len(), k.chars().take(40).collect::<String>(), k.chars().rev().take(20).collect::<String>().chars().rev().collect::<String>()) }
            }
        }
    }
    println!("пар {}, совпало {}, по регулярке {}, не найдено {}, другое значение {}, пропущено (регулярки/длинные) {}; регулярок в словаре {} (битых {})",
        pack.len(), ok, dynm, miss, wrong, skipped, d.regex_count(), d.regex_bad());
}
