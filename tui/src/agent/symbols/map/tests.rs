use super::super::tests::{project, Project};
use super::super::*;
use super::words::{asked, number, parts};
use super::{wanted, *};
use crate::agent::tests::call;
use crate::agent::Agent;
use std::fs;
use std::os::unix::fs::symlink;

fn agent(d: &Path) -> Agent {
    let mut a = Agent::new(d.into());
    (a.map, a.hashline) = (Some(TOKENS), false);
    a
}

fn ask(a: &mut Agent, args: &str) -> String {
    a.run(&call("symbols", args), &AtomicBool::new(false)).1
}

/// The map for these words, and its files in their order.
fn map(a: &mut Agent, about: &str) -> (String, Vec<String>) {
    let out = ask(a, &format!(r#"{{"about":{}}}"#, crate::json::escape_str(about)));
    let files = out.lines().filter(|l| l.contains(" lines)")).filter_map(|l| l.split(' ').next()).map(str::to_string).collect();
    (out, files)
}

/// A shop in Python: `orders` uses `price_with_tax` of `tax`, `report` uses `orders`; `weather` has nothing to do with them.
fn shop(tag: &str) -> Project {
    project(tag, &[
        ("shop/tax.py", "RATE = 19\n\ndef price_with_tax(net):\n    return net * RATE\n"),
        ("shop/orders.py", "from tax import price_with_tax\n\nclass Order:\n    def total(self):\n        return price_with_tax(self.net)\n\ndef load_orders(path):\n    return []\n"),
        ("shop/report.py", "from orders import load_orders\n\ndef monthly_report():\n    return load_orders('x')\n"),
        ("shop/weather.py", "def forecast_tomorrow():\n    return 'rain'\n"),
        ("shop/zoo.py", "def feed_animals():\n    return 'hay'\n"),
    ])
}

#[test]
fn words_of_names() {
    assert_eq!(parts("readFile HTTPServer read_file x2 a é-Über"), ["read", "file", "http", "server", "read", "file", "x2", "über"]);
    assert_eq!(asked("Edited files: the edit of EDITING"), [number("edit")]);
    assert_eq!(number("a"), 0xaf63_dc4c_8601_ec8c, "the same in every run and on every computer");
}

#[test]
fn the_setting() {
    for (set, want) in [(None, Some(TOKENS)), (Some("on"), Some(TOKENS)), (Some("2000"), Some(2000)), (Some("5"), Some(1000)), (Some("99999"), Some(8000)), (Some("off"), None), (Some("0"), None)] {
        assert_eq!(wanted(set), want, "{:?}", set);
    }
    let d = shop("map-off");
    let mut a = agent(&d);
    let without = ask(&mut a, "{}");
    a.map = None;
    assert_eq!(map(&mut a, "tax").0, without, "off: about is not known");
    // the two definitions differ in this tool only
    let (off, on) = (crate::agent::tool_defs_as(false, false), crate::agent::tool_defs_as(false, true));
    let differ: Vec<usize> = (0..off.len()).filter(|i| off[*i].to_json() != on[*i].to_json()).collect();
    assert_eq!((off.len(), differ), (on.len(), vec![8]));
    assert!(on[8].to_json().contains("\"about\"") && !off[8].to_json().contains("about"));
}

#[test]
fn the_words_first_and_then_what_is_connected() {
    let d = shop("map-words");
    let (out, files) = map(&mut agent(&d), "wrong tax in the price");
    // `orders` has the words too; `report` has none, but uses `orders`
    assert_eq!(files[..3], ["shop/tax.py", "shop/orders.py", "shop/report.py"], "{}", out);
    assert!(out.starts_with("shop/tax.py (4 lines)\n  3-4 def price_with_tax(net)\n") && out.contains("  3-5 class Order\n    4-5 def total(self)\n"), "{}", out);
    assert!(out.ends_with("grep finds text]\n") && out.contains("[the 5 source files here"));
    // the same each time, from the cache or not
    let again = map(&mut agent(&d), "wrong tax in the price").0;
    fs::write(d.join("shop/tax.py"), fs::read(d.join("shop/tax.py")).unwrap()).unwrap();
    assert!(out == again && out == map(&mut agent(&d), "wrong tax in the price").0);
}

#[test]
fn open_files_pull_their_neighbours_up() {
    let d = shop("map-open");
    let nothing = map(&mut agent(&d), "qqq").1;
    let place = |files: &[String], f: &str| files.iter().position(|x| x == f).unwrap();
    let mut a = agent(&d);
    a.run(&call("read", r#"{"path":"shop/report.py"}"#), &AtomicBool::new(false));
    let read = map(&mut a, "qqq").1;
    assert_eq!(read[..2], ["shop/report.py", "shop/orders.py"], "before: {:?}", nothing);
    // an edited file counts more than one that was read
    a.run(&call("edit", r#"{"path":"shop/zoo.py","old":"hay","new":"grass"}"#), &AtomicBool::new(false));
    assert_eq!(map(&mut a, "qqq").1[0], "shop/zoo.py");
    // and one named in the question, also by a part of its path
    for q in ["look at weather.py", "fix `shop/weather.py`, please", "in ./shop/weather.py."] {
        assert_eq!(map(&mut agent(&d), q).1[0], "shop/weather.py", "{}", q);
    }
    assert!(place(&nothing, "shop/weather.py") > 0);
}

#[test]
fn the_question_of_the_user_counts_without_about() {
    let many: Vec<(String, String)> = (0..500).map(|i| (format!("m{:03}.py", i), format!("def some_function_with_a_long_name_{0}(first_argument, second_argument):\n    pass\n", i))).collect();
    let mut files: Vec<(&str, &str)> = many.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    files.push(("zz.py", "def melt_the_snow():\n    pass\n"));
    let d = project("map-question", &files);
    let mut a = agent(&d);
    a.asked("Why does the snow not melt?");
    let out = ask(&mut a, "{}");
    assert!(out.starts_with("zz.py (2 lines)\n  1-2 def melt_the_snow()\n") && out.contains("\nless likely: m") && out.contains(" more files\n"), "{}", out);
    // each map keeps to its tokens
    for tokens in [1000, 2000, 8000] {
        a.map = Some(tokens);
        let size = ask(&mut a, "{}").len();
        assert!(size <= tokens * BYTES_5 / 5 + 300 && size > tokens * 2, "{}: {}", tokens, size);
    }
    // a name that all of them have connects nothing, and a file alone has no map
    assert!(ask(&mut a, r#"{"path":"zz.py","about":"snow"}"#).starts_with("zz.py (2 lines)\n  1-2 def"));
    assert_eq!(ask(&mut a, r#"{"symbol":"melt_the_snow","about":"snow"}"#), "zz.py\n1\tdef melt_the_snow():\n2\t    pass\n[file has 2 lines]\n".replace("[file has 2 lines]\n", ""));
}

#[test]
fn one_large_file_does_not_take_the_room_of_the_others() {
    let large: String = (0..3000).map(|i| format!("def tax_number_{}(a):\n    pass\n", i)).collect();
    let d = project("map-large", &[("big.py", &large), ("small.py", "def other_tax():\n    pass\n"), ("last.py", "def nothing_here():\n    pass\n")]);
    let (out, files) = map(&mut agent(&d), "tax number");
    assert!(files.len() == 3 && out.contains("def other_tax()") && out.len() < TOKENS * BYTES_5 / 5, "{}", out);
}

#[test]
fn a_changed_file_is_noticed() {
    let d = shop("map-cache");
    let mut a = agent(&d);
    assert!(!map(&mut a, "refund").0.contains("refund"));
    let f = d.join("shop/zoo.py");
    let before = cache::stamp(&fs::metadata(&f).unwrap());
    assert!(cache::get(&f, before).is_some(), "kept");
    // as long as before, and with the old time
    let time = fs::metadata(&f).unwrap().modified().unwrap();
    fs::write(&f, "def pay_refunds():\n     return 'hay'\n").unwrap();
    fs::File::options().write(true).open(&f).unwrap().set_modified(time).unwrap();
    let now = cache::stamp(&fs::metadata(&f).unwrap());
    assert!(now.0 == before.0 && now.1 == before.1 && cache::get(&f, now).is_none());
    assert!(map(&mut a, "refund").0.starts_with("shop/zoo.py (2 lines)\n  1-2 def pay_refunds()\n"));
    fs::remove_file(&f).unwrap();
    assert!(!map(&mut a, "refund").0.contains("zoo"));
}

#[test]
fn nothing_private_ignored_or_outside() {
    let f = "def tax_secret():\n    pass\n";
    let d = project("map-private", &[
        ("p/a.py", "def tax_open():\n    pass\n"), ("p/.git/x.py", f), ("p/.gitignore", "out/\nold.py\n"), ("p/out/x.py", f), ("p/old.py", f), ("p/node_modules/x.js", "function tax_secret() {}"),
        ("p/target/x.rs", "fn tax_secret() {}"), ("p/.ssh/x.py", f), ("p/id_rsa.py", f), ("p/sub/.mozilla/x.py", f), ("outside/s.py", f),
    ]);
    symlink(d.join("outside"), d.join("p/link")).unwrap();
    symlink(d.join("outside/s.py"), d.join("p/link.py")).unwrap();
    let mut a = agent(&d.join("p"));
    a.run(&call("read", r#"{"path":"../outside/s.py"}"#), &AtomicBool::new(false));
    let (out, files) = map(&mut a, "tax secret in ../outside/s.py and id_rsa.py");
    assert!(files == ["a.py"] && !out.contains("secret") && out.contains("[the 1 source files"), "{}", out);
}

#[test]
fn broken_files_and_all_languages() {
    let d = project("map-broken", &[
        ("a.rs", "pub fn mix_colours() {}\n"), ("b.c", "int mix_colours_fast(int a) { return a; }\n"), ("c.cpp", "class Palette { void mix(); };\n"), ("d.js", "import { blend } from './e';\nexport const mixer = () => blend();\n"),
        ("e.ts", "export function blend(): void {}\n"), ("f.tsx", "export const MixView = () => <b/>;\n"), ("g.h", "int mix_all(int a);\n"),
        ("bad.py", "def mix_ok(): pass\ndef broken(:\n    pass\n"), ("fake.py", "%PDF-1.7 mix\n"), ("empty.py", ""), ("bytes.py", "\u{0}\u{1}mix"),
    ]);
    fs::write(d.join("large.c"), "int mix;\n".repeat(400_000)).unwrap();
    fs::write(d.join("odd.rs"), b"fn mix_\xff\xfe() {}\n").unwrap();
    let (out, files) = map(&mut agent(&d), "mix colours");
    for f in ["a.rs", "b.c", "c.cpp", "d.js", "e.ts", "f.tsx", "g.h", "bad.py"] {
        assert!(files.iter().any(|x| x == f), "{} {}", f, out);
    }
    assert!(!files.iter().any(|x| x == "fake.py" || x == "large.c") && out.contains("not possible: fake.py, large.c]") && out.contains("mix_ok"), "{}", out);
    // the use in one language finds the definition in another
    let ts = map(&mut agent(&d), "mixer").1;
    assert!(ts[0] == "d.js" && ts[1] == "e.ts", "{:?}", ts);
    // no words, no files
    assert!(map(&mut agent(&d), "?! …").1.len() > 5);
    fs::create_dir(d.join("none")).unwrap();
    assert!(ask(&mut agent(&d), r#"{"path":"none","about":"mix"}"#).starts_with("No source files here"));
}
