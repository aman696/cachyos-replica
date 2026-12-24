use super::*;

/// Each piece as `kind:text`.
fn found(name: &str, text: &str) -> Vec<String> {
    code(name, text).unwrap().iter().map(|(r, k)| format!("{:?}:{}", k, &text[r.clone()])).collect()
}

fn has(name: &str, text: &str, wanted: &[&str]) {
    let f = found(name, text);
    for w in wanted {
        assert!(f.iter().any(|x| x == w), "{name}: no {w} in {f:?}");
    }
}

#[test]
fn every_language_has_its_colours() {
    has("rust", "// n\n#[test]\nfn go(a: u8) -> Vec<T> { let s = \"x\"; MAX_N + 12 + a.len() + self.b; true }", &[
        "Comment:// n", "Attribute:#[test]", "Keyword:fn", "Function:go", "Type:u8", "Type:Vec", "Text:\"x\"", "Constant:MAX_N", "Number:12", "Function:len", "Property:b", "Constant:true",
    ]);
    has("py", "import os\ndef go(a):\n    \"\"\"doc\"\"\"\n    return f\"{a}!\" + 'b' + 1.5 # end\nclass Abc: pass", &[
        "Keyword:import", "Function:go", "Text:\"\"\"doc\"\"\"", "Text:f\"", "Text:!\"", "Number:1.5", "Comment:# end", "Type:Abc",
    ]);
    has("c", "#include <a.h>\nstatic int add(char *b) { return b->n + 0x1F; } /* c */", &["Keyword:#include", "Text:<a.h>", "Type:int", "Function:add", "Property:n", "Number:0x1F", "Comment:/* c */"]);
    has("C++", "namespace a { class B : public C { virtual void f(); }; } auto x = R\"(raw)\"; return 1;", &["Keyword:namespace", "Keyword:class", "Keyword:virtual", "Function:f", "Text:R\"(raw)\"", "Keyword:return"]);
    has("js", "const f = (a) => `x${a}y`; // c\nnew Foo(null, 3).bar(/re/)", &["Keyword:const", "Function:f", "Text:`x", "Text:y`", "Comment:// c", "Type:Foo", "Constant:null", "Number:3", "Function:bar", "Text:/re/"]);
    has("jsx", "const a = <div id=\"x\">t</div>;", &["Type:div", "Attribute:id", "Text:\"x\""]);
    has("ts", "interface A { b: string } let c = 1;", &["Keyword:interface", "Type:A", "Property:b", "Type:string", "Keyword:let", "Number:1"]);
    has("tsx", "type A = number; const a = <b id=\"x\"/>;", &["Keyword:type", "Type:number", "Type:b", "Text:\"x\""]);
}

#[test]
fn other_languages_and_long_texts_stay_plain() {
    for name in ["", "html", "sh", "json", "text", "diff", "go", "rustx", "p y"] {
        assert_eq!(code(name, "fn x() {}"), None, "{name}");
    }
    for name in ["RS", "Python", "mjs", "cc", "hpp", "TSX", "h"] {
        assert!(language(name).is_some(), "{name}");
    }
    let line = "let a = 1;\n";
    assert!(code("rs", &line.repeat(MAX_CODE / line.len())).is_some());
    assert_eq!(code("rs", &line.repeat(MAX_CODE / line.len() + 1)), None);
}

#[test]
fn the_time_has_an_end() {
    let g = grammar(Lang::Rust).unwrap();
    // nothing in it has a colour: only the look at the clock inside the search ends this
    let t = Instant::now();
    assert_eq!(parse(g, &"(".repeat(MAX_CODE), Duration::from_millis(50)), None);
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
}

/// The parser for C takes memory with the square of this text's length, 2 GB for 20 KB, and cannot be stopped in between.
/// Without the limit this test ends the whole test run.
#[test]
fn the_memory_has_an_end() {
    let bad = |n: usize| "x => ".repeat(n);
    assert_eq!(code("c", &bad(MAX_CODE / 5)), None);
    // the same block goes on: it is not tried again
    let t = Instant::now();
    code("c", &bad(1000));
    assert_eq!(code("c", &bad(1001)), None);
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

/// The texts that are kept for `lang`, with whether they were too slow.
fn kept(start: &str) -> Vec<(usize, bool)> {
    KEEP.lock().unwrap().iter().filter(|k| k.code.starts_with(start)).map(|k| (k.code.len(), k.pieces.is_none())).collect()
}

#[test]
fn finished_blocks_are_kept_up_to_a_bound() {
    let done = "let finished_block = 1;";
    let first = code("rs", done).unwrap();
    for i in 0..50 {
        // the next block of the answer grows
        code("js", &format!("let growing_block = {}", "1".repeat(i)));
        assert!(Arc::ptr_eq(&first, &code("rs", done).unwrap()));
    }
    // other tests run beside this one, so a few states can stay
    assert!(kept("let growing_block").len() < 50);
    // in the same test: so many texts drive out those above
    for i in 0..KEPT_TEXTS + 20 {
        code("c", &format!("int bound_{i};"));
    }
    let k = KEEP.lock().unwrap();
    assert!(k.len() <= KEPT_TEXTS && k.iter().map(|k| k.code.len()).sum::<usize>() <= KEPT);
}

/// Every cut of a text, and odd characters: the pieces are in order, apart, inside, and never cut a character.
#[test]
fn half_code_is_no_problem() {
    let odd = "fn é(\"日本\u{0}\u{202e}\r\n'\\\u{1b}[2J /* ``` */ #[x( r#\"\u{feff} f\"{a:{b}}\" `${`${` <a b='</a> 🦅\u{301}";
    let g = [Lang::Rust, Lang::Python, Lang::C, Lang::Cpp, Lang::JavaScript, Lang::TypeScript, Lang::Tsx].map(|l| grammar(l).unwrap());
    for g in g {
        for (i, _) in odd.char_indices() {
            for t in [&odd[..i], &odd[i..]] {
                let mut at = 0;
                for (r, _) in parse(g, t, TIME).unwrap() {
                    assert!(r.start >= at && r.start < r.end && t.get(r.clone()).is_some(), "{r:?} of {t:?}");
                    at = r.end;
                }
            }
        }
    }
}

#[test]
fn pieces_are_cut_to_a_part() {
    let p = [(2..5, Kind::Text), (5..6, Kind::Number), (8..9, Kind::Keyword)];
    assert_eq!(inside(&p, 3..8).collect::<Vec<_>>(), [(0..2, Kind::Text), (2..3, Kind::Number)]);
    assert_eq!(inside(&p, 6..8).count(), 0);
    assert_eq!(all("abcdef", [(1..2, Kind::Text)]), [("a", None), ("b", Some(Kind::Text)), ("cdef", None)]);
    assert_eq!(all("é", [(1..2, Kind::Text), (0..9, Kind::Text)]), [("é", None)], "of another text");
}

fn rows(text: &str) -> Vec<(Row, Vec<String>)> {
    diff(text).into_iter().map(|l| (l.row, l.pieces.unwrap_or_default().into_iter().map(|(r, k)| format!("{:?}:{}", k, &l.text[r])).collect())).collect()
}

#[test]
fn a_diff_is_read_side_by_side() {
    let d = "--- a/x.py\n+++ b/x.py\n@@ -1,3 +1,3 @@\n \"\"\"a\n-if 1\n+if 2\n b\"\"\"\n@@ -9 +9,2 @@\n-if 1\n+if x:\n+    y(2\n--- a/n.txt\n+++ b/n.txt\n@@ -1 +1 @@\n-if 1\n+if 2\n";
    let r = rows(d);
    use Row::*;
    assert_eq!(r.iter().map(|x| x.0).collect::<Vec<_>>(), [Name, Name, Hunk, Context, Removed, Added, Context, Hunk, Removed, Added, Added, Name, Name, Hunk, Removed, Added]);
    assert_eq!((&r[4].1[..], &r[5].1[..], &r[6].1[..]), (&["Text:if 1".to_string()][..], &["Text:if 2".to_string()][..], &["Text:b\"\"\"".to_string()][..]), "a string over lines");
    assert_eq!(r[8].1, ["Keyword:if", "Number:1"], "a hunk starts anew");
    assert!(r[10].1.contains(&"Number:2".into()));
    assert!(r[14].1.is_empty() && r[15].1.is_empty(), "a text file");
}

#[test]
fn a_removed_line_with_two_dashes_is_no_name() {
    let r = rows("--- a/x.c\n+++ /dev/null\n@@ -1,2 +0,0 @@\n--- 1;\n-return 1;\n\\ No newline at end of file\n");
    assert_eq!(r.iter().map(|x| x.0).collect::<Vec<_>>(), [Row::Name, Row::Name, Row::Hunk, Row::Removed, Row::Removed, Row::Context]);
    assert!(r[4].1.contains(&"Keyword:return".into()), "{r:?}");
}

#[test]
fn broken_diffs_are_no_problem() {
    let d = "--- a/é.rs\n+++ b/é.rs\n@@ -1,9 +1,9999999999999999999999 @@\n+é\n@@ -1,3 +1,3 @@\n let é = \"日\n-\n+\n[cut: 3 more lines]\n@@\n--- \n+++ \n@@ -x +y @@\n+x\n-y\n\n é\n@@ -1,2 +1,2 @@\né\n+";
    for (i, _) in d.char_indices() {
        for t in [&d[..i], &d[i..]] {
            assert_eq!(diff(t).iter().map(|l| l.text).collect::<Vec<_>>(), t.lines().collect::<Vec<_>>());
        }
    }
    assert_eq!(diff("+x")[0].row, Row::Added, "without a head");
}
