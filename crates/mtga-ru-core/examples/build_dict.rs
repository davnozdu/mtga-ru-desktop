//! pack.json [Raw_CardDatabase.mtga] → dict.bin, the same as the app does (flags 3, port 8737).
//! Used to check that the output is byte-identical with Android `DictBin` /
//! `mtga-ru-launcher/tools/build_dict_bin.py --db`.
//!
//!     cargo run --release -p mtga-ru-core --example build_dict -- pack.json dict.bin [Raw_CardDatabase.mtga]
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 2 {
        eprintln!("usage: build_dict pack.json dict.bin [Raw_CardDatabase.mtga]");
        std::process::exit(2);
    }
    let txt = std::fs::read_to_string(&a[0]).expect("pack.json");
    let pairs = mtga_ru_core::compiler::parse_pack_json(&txt).expect("json");
    let t = std::time::Instant::now();
    let extra = mtga_ru_core::cards::expand_pairs(&pairs, a.get(2).map(Path::new));
    let mut all = pairs.clone();
    all.extend(extra.iter().cloned());
    let (data, n, rx) = mtga_ru_core::compiler::build_dict_bin(&all, 3, 8737);
    std::fs::write(&a[1], &data).expect("write");
    println!(
        "раскрыто {} пар; dict.bin {} байт, пар {}, регулярок {}, {:?}",
        extra.len(),
        data.len(),
        n,
        rx,
        t.elapsed()
    );
}
