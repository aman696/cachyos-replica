use super::super::tests::{call, tmpdir};
use super::super::Agent;
use super::*;
use crate::json;
use std::fs;
use std::os::unix::fs::symlink;

/// A folder that goes with the test.
pub(super) struct Project(PathBuf);

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl std::ops::Deref for Project {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

/// A folder with these files.
pub(super) fn project(tag: &str, files: &[(&str, &str)]) -> Project {
    let d = tmpdir(&format!("symbols-{}", tag)).canonicalize().unwrap();
    for (name, text) in files {
        fs::create_dir_all(d.join(name).parent().unwrap()).unwrap();
        fs::write(d.join(name), text).unwrap();
    }
    Project(d)
}

fn run(d: &Path, args: &str) -> (String, String) {
    let mut a = Agent::new(d.into());
    a.map = None; // it has tests of its own
    a.run(&call("symbols", args), &AtomicBool::new(false))
}

fn ask(d: &Path, path: &str, symbol: &str) -> String {
    run(d, &format!(r#"{{"path":{},"symbol":{}}}"#, json::escape_str(path), json::escape_str(symbol))).1
}

/// The outline of one file with this text, without its first line.
fn list(name: &str, text: &str) -> String {
    let d = project(&format!("list-{}", name), &[(name, text)]);
    let out = run(&d, &format!(r#"{{"path":"{}"}}"#, name)).1;
    let (head, rest) = out.split_once('\n').unwrap();
    assert_eq!(head, format!("{} ({} lines)", name, text.lines().count()));
    rest.to_string()
}

#[test]
fn rust() {
    let text = "//! doc\nuse std::fmt;\n/// Doc\n#[derive(Debug)]\n// why\n#[allow(dead_code)]\npub struct Foo<T> { a: T }\nimpl<T: Clone> Foo<T> {\n    /// d\n    #[inline]\n    \
        pub fn new(\n        a: T,\n    ) -> Self {\n        Foo { a }\n    }\n}\nimpl<T> fmt::Display for Foo<T> { fn fmt(&self) {} }\npub trait Tr { fn need(&self); }\npub(crate) enum E { A }\n\
        const _: () = ();\nmacro_rules! mm { ($a:expr) => { $a }; }\nextern \"C\" { fn ext(a: i32); }\nmod sub;\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t1() { fn nested() {} }\n}\n";
    assert_eq!(list("a.rs", text), "  4-7 pub struct Foo<T>\n  8-16 impl<T: Clone> Foo<T>\n    10-15 pub fn new( a: T, ) -> Self\n  17 impl<T> fmt::Display for Foo<T>\n    17 fn fmt(&self)\n  \
        18 pub trait Tr\n    18 fn need(&self)\n  19 pub(crate) enum E\n  21 macro_rules! mm\n  22 fn ext(a: i32)\n  24-28 mod tests (+1 inside)\n");
}

#[test]
fn python() {
    let text = "import os\ntry:\n    import x\nexcept ImportError:\n    def x(): pass\nclass A(Base):\n    K = 1\n    @property\n    def v(self) -> int:\n        return 1\n    \
        async def go(self,\n                 a, b=3): pass\n    class In:\n        def deep(self): pass\n@dec(1)\n@dec2\ndef top(a: int) -> str:\n    def nested(): pass\n    return ''\n\n\nx = 1\n";
    assert_eq!(list("a.py", text), "  5 def x()\n  6-14 class A(Base)\n    8-10 def v(self) -> int\n    11-12 async def go(self, a, b=3)\n    13-14 class In\n      14 def deep(self)\n  15-19 def top(a: int) -> str\n");
}

#[test]
fn c() {
    let text = "#ifndef A_H\n#define A_H\n#define LED 13\n#define MAX(a,b) ((a)>(b)?(a):(b))\ntypedef struct node { int x; void (*cb)(int); } node_t;\ntypedef int (*handler)(int);\nstruct point { int x, y; };\n\
        enum color { RED };\nstruct later;\nint total;\nstatic int helper(int a);\nint *find(node_t *n, int key);\n#if defined(X)\n#elif defined(Y)\nchar *name(void)\n{\n    return 0;\n}\n#endif\n\
        int main(int argc, char **argv) { return 0; }\n#endif\n";
    assert_eq!(list("a.c", text), "  4 #define MAX(a,b)\n  5 typedef struct node node_t\n  6 typedef int (*handler)(int)\n  7 struct point\n  8 enum color\n  11 static int helper(int a)\n  \
        12 int *find(node_t *n, int key)\n  15-18 char *name(void)\n  20 int main(int argc, char **argv)\n  +1 #define\n");
    // the names that are not in the list are found all the same
    let d = project("c", &[("a.c", text)]);
    assert_eq!(ask(&d, "a.c", "LED"), "3\t#define LED 13\n[file has 21 lines]\n");
    assert!(ask(&d, "a.c", "struct node").starts_with("5\ttypedef") && ask(&d, "a.c", "node_t").starts_with("5\ttypedef"));
}

#[test]
fn cpp() {
    let text = "namespace app::core {\ntemplate <typename T>\nclass Stack : public Base<T> {\npublic:\n  Stack();\n  ~Stack();\n  void push(const T& v);\n  T& top() const { return x; }\n  \
        bool operator==(const Stack& o) const { return true; }\n  int size;\n#ifdef DEBUG\n  void dump() const;\n#endif\n};\ntemplate <typename T>\nvoid Stack<T>::push(const T& v) { }\n\
        using Ints = Stack<int>;\nenum class Mode : int { A };\nstruct Later;\n}\nint app::core::run(int a) { return a; }\n";
    assert_eq!(list("a.hpp", text), "  2-14 template <typename T> class Stack : public Base<T>\n    5 Stack()\n    6 ~Stack()\n    7 void push(const T& v)\n    8 T& top() const\n    \
        9 bool operator==(const Stack& o) const\n    12 void dump() const\n  15-16 template <typename T> void Stack<T>::push(const T& v)\n  17 using Ints = Stack<int>\n  18 enum class Mode : int\n  21 int app::core::run(int a)\n");
    let d = project("cpp", &[("a.hpp", text), ("q.h", "class APP_EXPORT Plain {\npublic:\n  void a();\n};\n")]);
    // where it is defined, and not where it is announced
    assert!(ask(&d, "a.hpp", "Stack::push").starts_with("15\ttemplate <typename T>\n16\tvoid Stack<T>::push"));
    assert!(ask(&d, "a.hpp", "Stack<T>::push(const T& v)").starts_with("15\t") && ask(&d, "a.hpp", "core::run").starts_with("21\t"));
    assert!(ask(&d, "a.hpp", "Stack").starts_with("2\ttemplate"), "the class, not its constructor");
    assert!(ask(&d, "a.hpp", "Stack::Stack").starts_with("5\t") && ask(&d, "a.hpp", "operator==").starts_with("9\t"));
    // a macro that the grammar does not know
    assert!(run(&d, r#"{"path":"q.h"}"#).1.ends_with("  1-4 class APP_EXPORT Plain\n    3 void a()\n"));
}

#[test]
fn javascript() {
    let text = "import x from 'x';\nconst hidden = 7;\nexport const LIMIT = 5;\nmodule.exports.run = function (a) { return a; };\n$('go').onclick = () => {};\nexport default { name: 'x' };\nfunction* gen() {}\n\
        const useX = (a) => { return 1; };\nclass Svc extends Base {\n  #n = 1;\n  constructor() { super(); }\n  handle = async (e) => { };\n  static get inst() { return 1; }\n}\n\
        async function go() { function nested() {} }\n";
    assert_eq!(list("a.js", text), "  3 export const LIMIT = 5\n  4 module.exports.run = function (a)\n  6 export default { name: 'x' }\n  7 function* gen()\n  8 const useX = (a) =>\n  9-14 class Svc extends Base\n    \
        11 constructor()\n    12 handle = async (e) =>\n    13 static get inst()\n  15 async function go()\n");
    let d = project("js", &[("a.mjs", text), ("a.jsx", "export default function App() { return <b>{1}</b>; }\n")]);
    assert!(ask(&d, "a.mjs", "Svc.handle").starts_with("12\t") && ask(&d, "a.mjs", "run").starts_with("4\t") && ask(&d, "a.jsx", "App").starts_with("1\t"));
}

#[test]
fn typescript() {
    let text = "export interface Props { a: string; f(): void }\nexport type Id = string | number;\nexport enum Kind { A }\nexport abstract class Shape<T> {\n  private n = 1;\n  constructor(private h: Http) {}\n  \
        @On('x')\n  onX(e: Event): void {}\n  abstract area(): number;\n}\ndeclare function decl(a: number): string;\nnamespace NS { export function inner() {} }\nfunction over(a: string): void;\nfunction over(a: any) {}\n";
    let want = "  1 export interface Props\n  2 export type Id = string | number\n  3 export enum Kind\n  4-10 export abstract class Shape<T>\n    6 constructor(private h: Http)\n    7-8 onX(e: Event): void\n    \
        9 abstract area(): number\n  11 declare function decl(a: number): string\n  12 namespace NS\n    12 export function inner()\n  13 function over(a: string): void\n  14 function over(a: any)\n";
    assert_eq!(list("a.ts", text), want);
    let card = "export const Card = ({ t }: { t: string }) => <b>{t}</b>;\n";
    assert_eq!(list("a.tsx", &format!("{}{}", text, card)), format!("{}  15 export const Card = ({{ t }}: {{ t: string }}) =>\n", want));
}

#[test]
fn a_symbol_is_read_and_can_be_edited() {
    let text = "class A:\n    def go(self):\n        return 1\n\n    def stop(self):\n        return 2\n";
    let d = project("edit", &[("src/a.py", text)]);
    let no = AtomicBool::new(false);
    let mut a = Agent::new(d.to_path_buf());
    a.hashline = false;
    let (label, out) = a.run(&call("symbols", r#"{"path":"src/a.py","symbol":"A.go"}"#), &no);
    assert_eq!((label.as_str(), out.as_str()), ("◆ symbols A.go in src/a.py", "2\t    def go(self):\n3\t        return 1\n[file has 6 lines]\n"));
    // the same as read
    assert_eq!(a.run(&call("read", r#"{"path":"src/a.py","offset":2,"limit":2}"#), &no).1, out);
    assert!(a.run(&call("edit", r#"{"path":"src/a.py","old":"return 1","new":"return 3"}"#), &no).1.starts_with("Edited"));
    // with tags, which edit takes
    a.hashline = true;
    let out = a.run(&call("symbols", r#"{"path":"src/a.py","symbol":"stop"}"#), &no).1;
    assert_eq!(a.run(&call("read", r#"{"path":"src/a.py","offset":5,"limit":2}"#), &no).1, out);
    let tag = out.lines().nth(1).unwrap().split('|').next().unwrap();
    assert!(tag.starts_with("6:"), "{}", out);
    let args = format!(r#"{{"path":"src/a.py","edits":[{{"start_tag":"{0}","end_tag":"{0}","replacement":"        return 4"}}]}}"#, tag);
    assert!(a.run(&call("edit", &args), &no).1.starts_with("Edited"));
    assert_eq!(fs::read_to_string(d.join("src/a.py")).unwrap(), text.replace("return 1", "return 3").replace("return 2", "return 4"));
}

#[test]
fn several_matches_are_listed_and_a_missing_one_has_neighbours() {
    let rs = "struct A;\nstruct B;\nimpl A { fn run(&self) {} }\nimpl B {\n    fn run(&self) {}\n}\nimpl Drop for B { fn drop(&mut self) {} }\n";
    let d = project("find", &[("a.rs", rs), ("sub/b.py", "def only_here():\n    pass\n"), ("sub/c.h", "int f(int a);\n"), ("sub/c.c", "int f(int a) { return a; }\n")]);
    let out = ask(&d, "a.rs", "run");
    assert_eq!(out, "2 places have this name:\n3 A::run  fn run(&self)\n5 B::run  fn run(&self)\n[name one as Type::method, or use read with offset and limit]\n");
    for one in ["B::run", "B.run", "fn B::run(&self)", " B::run() "] {
        assert!(ask(&d, "a.rs", one).starts_with("5\t"), "{}", one);
    }
    // the type itself, and where the rest of it is
    assert_eq!(ask(&d, "a.rs", "B"), "2\tstruct B;\n[file has 7 lines]\n[more of it: 4-6 impl B; 7 impl Drop for B]\n");
    assert!(ask(&d, "a.rs", "impl Drop for B").starts_with("7\t") && ask(&d, "a.rs", "impl A").starts_with("3\t") && ask(&d, "a.rs", "impl B").starts_with("4\t"));
    // in a folder
    assert_eq!(ask(&d, "", "only_here"), "sub/b.py\n1\tdef only_here():\n2\t    pass\n");
    assert!(ask(&d, "", "f").starts_with("sub/c.c\n1\t"), "not the header");
    assert!(ask(&d, "", "run").contains("\na.rs:5 B::run  fn run"));
    let (label, out) = run(&d, r#"{"path":"a.rs","symbol":"rum"}"#);
    assert!(label.ends_with('✗') && out == "Error: no symbol \"rum\" found; closest: A::run, B::run", "{} {}", label, out);
    assert!(ask(&d, "", "only").contains("closest: only_here") && ask(&d, "a.rs", "RUN").contains("closest: A::run") && ask(&d, "a.rs", "zzzzzz").contains("without \"symbol\""));
    for odd in ["::", "()", "impl", "impl ", "impl<", "é::", "\u{0}"] {
        assert!(ask(&d, "a.rs", odd).starts_with("Error"), "{:?}", odd);
    }
}

#[test]
fn a_folder_without_what_git_ignores_or_what_is_private() {
    let f = "def f(): pass\n";
    let d = project("folder", &[
        ("p/a.py", f), ("p/.github/b.py", f), ("p/sub/c.py", f), ("p/notes.txt", "def no(): pass"), ("p/.gitignore", "out/\nold.py\n"), ("p/.git/x.py", f), ("p/out/x.py", f), ("p/old.py", f),
        ("p/node_modules/x.js", "function x() {}"), ("p/target/x.rs", "fn x() {}"), ("p/.ssh/x.py", f), ("p/sub/.mozilla/x.py", f), ("p/id_rsa.py", f), ("secret/s.py", "def secret(): pass\n"),
    ]);
    symlink(d.join("secret"), d.join("p/link")).unwrap();
    symlink(d.join("secret/s.py"), d.join("p/link.py")).unwrap();
    let want = ".github/b.py (1 lines)\n  1 def f()\na.py (1 lines)\n  1 def f()\nsub/c.py (1 lines)\n  1 def f()\n";
    let p = d.join("p");
    assert_eq!(run(&p, "{}"), ("◆ symbols".into(), want.into()));
    assert_eq!(run(&d, r#"{"path":"p//"}"#).1, want.replace(".github", "p/.github").replace("a.py", "p/a.py").replace("sub", "p/sub"));
    assert!(ask(&p, "", "secret").starts_with("Error: no symbol"));
    assert!(ask(&p, "", "f").starts_with("3 places"));
    // without any
    assert!(run(&d, r#"{"path":"p/out/none"}"#).0.ends_with('✗'));
    fs::create_dir(d.join("empty")).unwrap();
    assert!(run(&d, r#"{"path":"empty"}"#).1.starts_with("No source files here"));
}

#[test]
fn what_is_no_source_is_refused() {
    let d = project("other", &[("a.txt", "def f(): pass"), ("doc.py", "%PDF-1.7\n"), ("tool", "#!/usr/bin/env python3\ndef f(): pass\n"), ("empty.rs", "")]);
    fs::write(d.join("big.c"), "int a;\n".repeat(400_000)).unwrap();
    for (f, why) in [("a.txt", "knows only"), ("doc.py", "knows only"), ("big.c", "too large"), ("none.rs", "none.rs")] {
        let (label, out) = run(&d, &format!(r#"{{"path":"{}"}}"#, f));
        assert!(label.ends_with('✗') && out.starts_with("Error") && out.contains(why), "{}: {}", f, out);
    }
    assert_eq!(run(&d, r#"{"path":"/dev/zero"}"#).1, "Error: /dev/zero is not a regular file");
    assert_eq!(run(&d, r#"{"path":"tool"}"#).1, "tool (2 lines)\n  2 def f()\n");
    assert_eq!(run(&d, r#"{"path":"empty.rs"}"#).1, "empty.rs (0 lines)\nNo functions or types found.\n");
    // in a folder it is named and the rest is there
    let out = run(&d, "{}").1;
    assert!(out.contains("empty.rs (0 lines)") && out.ends_with("[not read, too large or not possible: big.c, doc.py]\n"), "{}", out);
}

#[test]
fn an_answer_stays_small_and_says_what_is_missing() {
    let few = "fn aaaaaaaaaaaaaaaaaaaa() {}\n";
    let many = |n: usize| (0..n).map(|i| format!("fn number_{}(a: u32) {{}}\n", i)).collect::<String>();
    let methods = format!("struct A;\nimpl A {{\n{}}}\nstruct Last;\n", many(1000));
    let d = project("caps", &[("one/many.rs", &many(3000)), ("one/methods.rs", &methods), ("long.py", &format!("def f({}): pass\n", "é, ".repeat(5000)))]);
    let small = |out: &str| assert!(out.len() < OUT_MAX + 500, "{}", out.len());
    // more than fits: the first ones, and from where on the rest is
    let out = run(&d, r#"{"path":"one/many.rs"}"#).1;
    small(&out);
    let shown = out.lines().filter(|l| l.contains(" fn number_")).count();
    assert!(shown > 300 && out.ends_with(&format!("\n[{} left out here, all from line {} on among them: give the name of one as symbol, or look for it with grep]\n", 3000 - shown, shown + 1)), "{} {}", shown, &out[out.len() - 200..]);
    assert!(ask(&d, "one/many.rs", "number_2999").starts_with("3000\t"));
    // methods only as far as there is room, all types first
    let out = run(&d, r#"{"path":"one/methods.rs"}"#).1;
    small(&out);
    let shown = out.lines().filter(|l| l.contains(" fn number_")).count();
    assert!(shown > 300 && out.contains(&format!("impl A (+{} inside)\n", 1000 - shown)) && out.contains(" struct Last\n") && out.contains(&format!("[{} left out here: give the name", 1000 - shown)), "{}", &out[out.len() - 200..]);
    // a folder: only names, and then not all files
    let out = run(&d, r#"{"path":"one"}"#).1;
    small(&out);
    assert!(out.starts_with("one/many.rs (3000 lines): number_0 number_1 ") && out.contains("\none/methods.rs (1004 lines): A Last\n") && out.ends_with("or of a smaller folder]\n"), "{}", out);
    for i in 0..400 {
        fs::write(d.join(format!("one/x{:03}.rs", i)), few.repeat(5)).unwrap();
    }
    let out = run(&d, r#"{"path":"one"}"#).1;
    small(&out);
    let shown = out.lines().filter(|l| l.contains(" lines):")).count();
    assert!(shown > 100 && out.contains(&format!("\n[{} more files left out, and of the others only the names", 402 - shown)), "{} {}", shown, &out[out.len() - 200..]);
    // a long signature
    let out = run(&d, r#"{"path":"long.py"}"#).1;
    assert!(out.len() < 500 && out.ends_with("…\n"), "{}", out);
}

#[test]
fn a_long_symbol_says_how_to_go_on() {
    let d = project("long", &[("a.rs", &format!("fn a() {{\n{}}}\nfn b() {{}}\n", "    call_something(1, 2, 3);\n".repeat(1900)))]);
    let out = ask(&d, "a.rs", "a");
    assert!(out.len() < super::super::OUT_CAP + 300 && out.ends_with("[it ends at line 1902: go on with read]\n"), "{}", &out[out.len() - 200..]);
}

#[test]
fn it_stops_in_time() {
    let d = project("stop", &[("a.c", &"int f(int a) { return a + 1; }\n".repeat(50_000))]);
    let src = fs::read(d.join("a.c")).unwrap();
    let lang = syntax::language("c").unwrap();
    let (go, stop) = (AtomicBool::new(false), AtomicBool::new(true));
    let later = Instant::now() + Duration::from_secs(60);
    assert!(items::items(src.clone(), &lang, Instant::now(), &go).is_none() && items::items(src, &lang, later, &stop).is_none());
    for args in [r#"{"path":"a.c"}"#, "{}"] {
        assert_eq!(Agent::new(d.to_path_buf()).run(&call("symbols", args), &stop).1, "Error: stopped by user");
    }
}

#[test]
fn broken_files_give_what_can_be_found() {
    let d = project("broken", &[
        ("a.rs", "struct Early;\nfn a() {\n    if x {\n}\nfn b() {}\nstruct Late;\n"),
        ("b.py", "def ok(): pass\ndef broken(:\n    pass\nclass Later:\n    def m(self): pass\n"),
        ("c.c", "int ok(void) { return 0; }\nint broken(void) { return ( ; }\nint later(void) { return 1; }\n"),
        ("d.ts", "class A { m() { return ( } }\nexport function later() {}\n"),
    ]);
    for (f, want) in [("a.rs", &["struct Early", "fn b()", "struct Late"][..]), ("b.py", &["def ok()", "class Later"]), ("c.c", &["int ok(void)", "int later(void)"]), ("d.ts", &["class A", "function later()"])] {
        let out = run(&d, &format!(r#"{{"path":"{}"}}"#, f)).1;
        assert!(out.contains("with syntax errors: some may be missing") && want.iter().all(|w| out.contains(w)), "{}", out);
    }
}

/// Broken, endless and very deep text.
fn odd() -> Vec<Vec<u8>> {
    let mut odd: Vec<Vec<u8>> = vec![
        vec![0xff; 5000], b"fn \xff\xfe() {}\nclass \xc3(\xff): pass\n".to_vec(), vec![0; 5000], vec![b'x'; 1_000_000], "é\u{202e}\n".repeat(2000).into_bytes(),
        [b"fn a() { \"".to_vec(), vec![0xe9; 300_000], b"\" }".to_vec()].concat(),
        b"\r\r\n\n".to_vec(), b"fn operator".to_vec(), b"int operator".to_vec(), b"class".to_vec(), b"#define".to_vec(), b"template<".to_vec(), b"export default".to_vec(), b"@a\n".to_vec(),
    ];
    // very deep: brackets, blocks, types, conditions, names
    for s in ["(", "{", "[", "class A {", "mod a {", "namespace a {", "struct A { struct B {", "#if X\n", "if x:\n ", "a::", "*", "template<class T> ", "@d ", "export default ", "x => ", "int (*"] {
        odd.push(s.repeat((120_000 / s.len()).min(20_000)).into_bytes());
    }
    odd
}

/// In a process of its own, because its memory is measured. Before there was a limit, one pair took more than 4 GB.
#[test]
fn nothing_makes_it_panic_or_take_much_memory() {
    const NAME: &str = "agent::symbols::tests::nothing_makes_it_panic_or_take_much_memory";
    if std::env::var_os("KESTREL_TEST_ODD").is_none() {
        let out = std::process::Command::new(std::env::current_exe().unwrap()).args([NAME, "--exact", "--nocapture"]).env("KESTREL_TEST_ODD", "1").output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && text.contains("1 passed"), "{} {}", out.status, text);
        return;
    }
    let peak = || {
        let status = fs::read_to_string("/proc/self/status").unwrap();
        status.lines().find_map(|l| l.strip_prefix("VmHWM:")).unwrap().trim().trim_end_matches(" kB").parse::<usize>().unwrap() >> 10
    };
    let d = tmpdir("symbols-odd");
    let odd = odd();
    let pairs: Vec<(usize, &str)> = (0..odd.len()).flat_map(|n| ["rs", "py", "c", "cpp", "js", "ts", "tsx"].map(|e| (n, e))).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let before = peak();
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some((n, e)) = pairs.get(next.fetch_add(1, Ordering::SeqCst)) {
                    let f = format!("a{}.{}", n, e);
                    fs::write(d.join(&f), &odd[*n]).unwrap();
                    let out = run(&d, &format!(r#"{{"path":"{}"}}"#, f)).1;
                    let one = if odd[*n].len() < 10_000 { ask(&d, &f, "A") } else { String::new() };
                    assert!(out.len().max(one.len()) < super::super::OUT_CAP + 5000 && !out.contains('\u{202e}') && !one.contains('\u{202e}'), "{} {}", n, e);
                    assert!(peak() < before + 200, "{} {}: {} MB, {} before", n, e, peak(), before);
                }
            });
        }
    });
    println!("{} MB before, {} at most", before, peak());
    let _ = fs::remove_dir_all(d);
}

#[test]
fn many_items_in_long_names_do_not_fill_the_memory() {
    let deep: String = (0..28).map(|i| format!("mod {}{} {{ ", "m".repeat(190), i)).collect();
    let d = project("names", &[("a.rs", &format!("{}{}", deep, "fn a(){}\n".repeat(100_000) + &"}".repeat(28)))]);
    assert!(run(&d, r#"{"path":"a.rs"}"#).1.contains("too much time or memory"));
}

/// How good the map is, and how fast: for each line `folder TAB question TAB open files` of a list the files in their order. By hand:
/// KESTREL_MAP_CASES=FILE cargo test --release -- --ignored --nocapture the_order_for_a_list
#[test]
#[ignore]
fn the_order_for_a_list() {
    let list = fs::read_to_string(std::env::var("KESTREL_MAP_CASES").unwrap()).unwrap();
    for l in list.lines() {
        let [dir, question, open] = l.split('\t').collect::<Vec<_>>()[..] else { panic!("{}", l) };
        let t = Instant::now();
        let looked = folder(Path::new(dir), "", &AtomicBool::new(false)).unwrap();
        let read = t.elapsed();
        let mut focus = Focus::default();
        open.split(' ').filter(|o| !o.is_empty()).for_each(|o| focus.note(&Path::new(dir).join(o), true));
        let t = Instant::now();
        let (order, map) = (map::order(&looked.files, question, &focus), t.elapsed());
        let names: Vec<&str> = order.iter().map(|i| looked.files[*i].shown.as_str()).collect();
        println!("ORDER\t{}\t{}\t{}\t{}", read.as_millis(), map.as_millis(), looked.files.len(), names.join(" "));
    }
}
