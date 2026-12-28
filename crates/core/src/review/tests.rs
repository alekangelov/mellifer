use serde_json::json;

use super::*;

/// The diff of one file, as git prints it, for its hunks.
fn changed(path: &str, hunks: &str) -> String {
    format!(
        ":100644 100644 1111 2222 M\t{path}\n\ndiff --git a/{path} b/{path}\n\
         index 1111..2222 100644\n--- a/{path}\n+++ b/{path}\n{hunks}"
    )
}

/// One hunk with the numbers it needs.
fn hunk(lines: &[&str]) -> String {
    let n = |not: char| lines.iter().filter(|l| !l.starts_with(not)).count();
    let head = format!("@@ -1,{} +1,{} @@\n", n('+'), n('-'));
    head + &lines.join("\n") + "\n"
}

fn one(path: &str, lines: &[&str]) -> File {
    read(changed(path, &hunk(lines)).as_bytes(), true).remove(0)
}

fn flags(path: &str, lines: &[&str]) -> Vec<(FlagKind, String)> {
    let f = one(path, lines);
    let all = f.flags.iter().chain(f.hunks.iter().flat_map(|h| &h.flags));
    all.map(|f| (f.kind, f.text.clone())).collect()
}

fn kinds(path: &str, lines: &[&str]) -> Vec<FlagKind> {
    flags(path, lines).into_iter().map(|f| f.0).collect()
}

#[test]
fn a_diff_with_everything_in_it() {
    let raw = concat!(
        ":100644 100644 1 2 M\ta b.txt\n",
        ":000000 100644 0 2 A\tnew.txt\n",
        ":100644 000000 1 0 D\told.txt\n",
        ":100644 100644 1 1 R100\tsrc/x.rs\tsrc/y.rs\n",
        ":100644 100755 1 1 M\trun.sh\n",
        ":100644 100644 1 2 M\tpic.png\n",
        ":100644 100644 1 2 M\t\"tab\\there \\303\\274\\\"q\\\".txt\"\n",
        ":100644 100644 1 2 M\tspaces.txt\n",
        "\n",
        "diff --git a/a b.txt b/a b.txt\nindex 1..2 100644\n--- a/a b.txt\t\n+++ b/a b.txt\t\n",
        "@@ -1,3 +1,4 @@ fn top() {\n one\n-two\n+2\n+\n three\n",
        "@@ -10 +11 @@\n-diff --git a/x b/x\n\\ No newline at end of file\n+--- end\n",
        "\\ No newline at end of file\n",
        "diff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n",
        "@@ -0,0 +1,2 @@\n+x\r\n+y\n",
        "diff --git a/old.txt b/old.txt\ndeleted file mode 100644\n--- a/old.txt\n+++ /dev/null\n",
        "@@ -1 +0,0 @@\n-gone\n",
        "diff --git a/src/x.rs b/src/y.rs\nsimilarity index 100%\nrename from src/x.rs\n",
        "rename to src/y.rs\n",
        "diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n",
        "diff --git a/pic.png b/pic.png\nindex 1..2\nBinary files a/pic.png and b/pic.png differ\n",
        "diff --git \"a/tab\\there \\303\\274\\\"q\\\".txt\" \"b/tab\\there \\303\\274\\\"q\\\".txt\"\n",
        "--- \"a/tab\"\n+++ \"b/tab\"\n@@ -1 +1 @@\n-a\n+b\n",
    );
    let f = parse(raw.as_bytes(), true);
    assert_eq!(f.len(), 8);
    let a = &f[0];
    assert_eq!((&a.path[..], a.added, a.removed), ("a b.txt", 3, 2));
    assert_eq!(a.hunks[0].within, "fn top() {");
    let at = |h: &Hunk| -> Vec<(Option<u32>, Option<u32>, String)> {
        let lines = h.lines.iter();
        lines.map(|l| (l.old, l.new, l.text.clone())).collect()
    };
    let l = |o, n, t: &str| (o, n, t.to_string());
    assert_eq!(
        at(&a.hunks[0]),
        [
            l(Some(1), Some(1), "one"),
            l(Some(2), None, "two"),
            l(None, Some(2), "2"),
            l(None, Some(3), ""),
            l(Some(3), Some(4), "three"),
        ]
    );
    // Lines that look like git's own.
    assert_eq!(a.hunks[1].lines[0].text, "diff --git a/x b/x");
    assert!(a.hunks[1].lines.iter().all(|l| l.no_end));
    assert_eq!(a.hunks[1].lines[1].text, "--- end");
    assert_eq!(f[1].state, State::New);
    assert_eq!(
        f[1].hunks[0].lines.iter().map(|l| l.cr).collect::<Vec<_>>(),
        [true, false]
    );
    assert_eq!((f[2].state, f[2].removed), (State::Deleted, 1));
    assert_eq!(f[3].state, State::Moved);
    assert_eq!(f[3].was.as_deref(), Some("src/x.rs"));
    assert_eq!((&f[3].path[..], &f[3].note), ("src/y.rs", &None));
    assert!(f[4].note.as_deref().unwrap().contains("run as a program"));
    assert!(f[5].binary && f[5].note.is_some());
    assert_eq!(f[6].path, "tab\there ü\"q\".txt");
    assert_eq!(f[6].hunks.len(), 1);
    // It is in the list, and git was told to ignore spaces.
    assert_eq!(
        f[7].note.as_deref(),
        Some("Only spaces or line ends changed.")
    );
}

#[test]
fn a_diff_that_was_cut_says_so() {
    let whole = format!(
        ":100644 100644 1 2 M\ta\n:100644 100644 1 2 M\tb\n:100644 100644 1 2 M\tc\n\n{}{}",
        changed("a", &hunk(&["-a", "+b"]))
            .split_once("\n\n")
            .unwrap()
            .1,
        changed("b", &hunk(&["-a", "+b", " c"]))
            .split_once("\n\n")
            .unwrap()
            .1,
    );
    for cut in [whole.len() - 3, whole.len() - 6] {
        let f = parse(&whole.as_bytes()[..cut], false);
        assert_eq!((f[0].left_out, f[0].hunks.len()), (0, 1));
        assert_eq!((f[1].left_out, f[1].hunks.len()), (1, 0));
        assert_eq!(f[2].left_out, 1);
        assert!(f[1].note.is_some() && f[2].note.is_some());
    }
}

#[test]
fn an_id_is_of_everything_in_a_hunk_and_its_place() {
    let id = |path: &str, text: &str| {
        parse(changed(path, text).as_bytes(), true)[0].hunks[0]
            .id
            .clone()
    };
    let hash = |id: &str| id.split('@').next().unwrap().to_string();
    let a = id("a.rs", "@@ -5,3 +5,3 @@ fn a\n x\n-old\n+new\n y\n");
    // Only the place is another one.
    let b = id("a.rs", "@@ -90,3 +95,3 @@ fn a\n x\n-old\n+new\n y\n");
    assert_eq!((&a[a.len() - 2..], &b[b.len() - 3..]), ("@5", "@90"));
    assert_eq!(hash(&a), hash(&b));
    for (path, other) in [
        // The same lines in another function, and between others.
        ("a.rs", "@@ -5,3 +5,3 @@ fn b\n x\n-old\n+new\n y\n"),
        ("a.rs", "@@ -5,3 +5,3 @@ fn a\n p\n-old\n+new\n y\n"),
        ("a.rs", "@@ -5,3 +5,3 @@ fn a\n x\n-old\n+newer\n y\n"),
        ("b.rs", "@@ -5,3 +5,3 @@ fn a\n x\n-old\n+new\n y\n"),
        // A line end is a change too.
        ("a.rs", "@@ -5,3 +5,3 @@ fn a\n x\n-old\n+new\r\n y\n"),
    ] {
        assert_ne!(hash(&a), hash(&id(path, other)), "{other}");
    }
}

#[test]
fn a_file_that_is_still_there_is_not_deleted() {
    let gone = |l: &str| {
        format!(
            ":100644 000000 1 0 D\ta.rs\n\ndiff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ /dev/null\n\
             @@ -1,2 +0,0 @@\n-#[test]\n-fn {l}() {{}}\n"
        )
    };
    let raw = gone("works");
    let f = read(raw.as_bytes(), true);
    assert_eq!((f[0].hunks.len(), f[0].untracked), (1, false));
    let there = [("a.rs".to_string(), false)].into();
    let f = &read_with(raw.as_bytes(), true, &there)[0];
    assert_eq!((f.state, f.untracked, f.removed), (State::Deleted, true, 0));
    // Its tests are not gone, so nothing says that.
    assert!(f.hunks.is_empty() && f.flags.is_empty(), "{f:?}");
    let note = f.note.as_ref().unwrap();
    assert!(note.starts_with("No longer tracked by git."), "{note}");
}

#[test]
fn words_that_changed() {
    let marked = |old: &str, new: &str| -> (Vec<String>, Vec<String>) {
        let f = one("a.txt", &[&format!("-{old}"), &format!("+{new}")]);
        let cut = |l: &Line| {
            let r = l.changed.iter();
            r.map(|(a, b)| l.text[*a as usize..*b as usize].to_string())
                .collect()
        };
        (cut(&f.hunks[0].lines[0]), cut(&f.hunks[0].lines[1]))
    };
    let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        marked("let total = a + b;", "let total = a - b;"),
        (s(&["+"]), s(&["-"]))
    );
    assert_eq!(
        marked("fn über(x: u8)", "fn über(x: u8, y: u16)"),
        (s(&[]), s(&[", y: u16"]))
    );
    // Another line altogether.
    assert_eq!(
        marked("return cache.get(key)", "for x in rows {"),
        (s(&[]), s(&[]))
    );
    // One line became three: the one it is like is found.
    let f = one(
        "a.rs",
        &[
            "-    call(a, b);",
            "+    // why",
            "+    if ok {",
            "+    call(a, c);",
        ],
    );
    let l = &f.hunks[0].lines;
    assert!(l[1].changed.is_empty() && l[2].changed.is_empty());
    assert_eq!(l[3].changed, [(12, 13)]);
}

#[test]
fn a_huge_line_is_cut_and_says_how_much() {
    let long = "ü".repeat(MAX_LINE);
    let f = one("a.min.txt", &[&format!("+{long}x")]);
    let l = &f.hunks[0].lines[0];
    assert_eq!(l.text.len() + l.cut as usize, long.len() + 1);
    assert!(l.text.len() <= MAX_LINE && l.text.chars().all(|c| c == 'ü'));
    // Two that differ only after the cut are two hunks.
    let g = one("a.min.txt", &[&format!("+{long}y")]);
    assert_ne!(f.hunks[0].id, g.hunks[0].id);
}

#[test]
fn secrets_far_into_a_line_are_found() {
    let key = "ghp_k3J9sQ2mX7vB4nT8wR1zL6pY5cH0dF";
    let fill = "var a=1;".repeat(MAX_LINE);
    let said = |path: &str, line: &str| -> Vec<String> {
        let f = flags(path, &[&format!("+{line}")]);
        f.into_iter().map(|f| f.1).collect()
    };
    let token = ["Looks like a GitHub token."];
    let bundle = format!("{fill}x=\"{key}\";{fill}");
    for p in ["src/a.js", "dist/a.min.js", "node_modules/a.js"] {
        assert_eq!(said(p, &bundle), token, "{p}");
    }
    // Where the line is cut.
    let half = format!("{}\"{key}\"", " ".repeat(MAX_LINE - 12));
    assert_eq!(said("a.js", &half), token);
    // All of it in one line.
    let rows = "{\"id\":1,\"name\":\"box\"},".repeat(MAX_LINE / 10);
    let json = format!("[{rows}{{\"password\":\"q8Zk2Lw9Xv4Rt7Bn1Mc6\"}},{rows}]");
    let word = ["Looks like a password or a key."];
    assert_eq!(said("data.json", &json), word);
    let baked = format!("{fill}api_key:\"q8Zk2Lw9Xv4Rt7Bn1Mc6\"{fill}");
    assert_eq!(said("a.min.js", &baked), word);
    let url = format!("{rows}postgres://app:x9Kq27Lmz4@db.shop.io/main {rows}");
    assert_eq!(said("a.sql", &url).len(), 1);
    assert!(said("a.min.js", &fill).is_empty());
    // Nothing of it is kept.
    let l = &one("a.js", &[&format!("+{bundle}")]).hunks[0].lines[0];
    assert!(!format!("{l:?}").contains(key));
    // One that is made to take long doesn't.
    let at = std::time::Instant::now();
    said("a.yml", &"password=".repeat(200_000));
    said("a.js", &"token:\"".repeat(200_000));
    said("a.js", &"://a:b".repeat(200_000));
    assert!(at.elapsed().as_secs() < 20, "{:?}", at.elapsed());
}

#[test]
fn secrets_in_a_text() {
    let has = [
        "Use the new key\n\nsk_live_4eC39HqLyjWDarjtT1zdp7dc",
        "maps: AIzaSyD9kQ2mX7vB4nT8wR1zL6pY5cH0dFg3aW8",
        "password = \"q8Zk2Lw9Xv4Rt7Bn1Mc6\"",
        "Password: q8Zk2Lw9Xv4Rt7Bn1Mc6",
        "see postgres://app:x9Kq27Lmz4@db.shop.io/main",
    ];
    for t in has {
        assert!(holds_secret(t), "{t}");
    }
    for t in [
        "Ask for the password again when the token is old",
        "Rename api_key to `apiKey` (#123)\n\nFixes https://github.com/acme/shop/issues/4",
        "Revert \"x\"\n\nThis reverts commit 3f786850e387550fdab836ed7e6dc881de23001b.",
        "password: \"hunter2\" in the docs",
    ] {
        assert!(!holds_secret(t), "{t}");
    }
}

#[test]
fn moved_lines() {
    let block = ["    let total = compute_total(items);", "    save(total);"];
    let f = one(
        "a.rs",
        &[
            &format!("-{}", block[0]),
            &format!("-{}", block[1]),
            "-}",
            " fn other() {",
            &format!("+    {}", block[0]),
            &format!("+    {}", block[1]),
            "+    done();",
        ],
    );
    let moved: Vec<bool> = f.hunks[0].lines.iter().map(|l| l.moved).collect();
    assert_eq!(moved, [true, true, false, false, true, true, false]);
    // Only written anew in its place, or too short to say.
    let f = one(
        "a.rs",
        &[
            "-let total = compute_total(items);",
            "+  let total = compute_total(items);",
        ],
    );
    assert!(f.hunks[0].lines.iter().all(|l| !l.moved));
    let f = one("a.rs", &["-return x;", " a", "+return x;"]);
    assert!(f.hunks[0].lines.iter().all(|l| !l.moved));
}

#[test]
fn what_stands_out_comes_first_and_what_a_program_wrote_last() {
    let mut raw = String::new();
    let mut body = String::new();
    for (p, line) in [
        ("Cargo.lock", "+version = 4"),
        ("README.md", "+Hello"),
        ("src/b.rs", "+let a = 1;"),
        ("src/c.rs", "+#[allow(dead_code)]"),
        ("tests/b.rs", "+let a = 1;"),
        ("gen/api.ts", "+// @generated by tool"),
    ] {
        let d = changed(p, &hunk(&[line]));
        let (a, b) = d.split_once("\n\n").unwrap();
        raw += &format!("{a}\n");
        body += b;
    }
    let files = read(format!("{raw}\n{body}").as_bytes(), true);
    let order: Vec<&str> = files.iter().map(|f| &f.path[..]).collect();
    assert_eq!(
        order,
        [
            "src/c.rs",
            "src/b.rs",
            "tests/b.rs",
            "README.md",
            "Cargo.lock",
            "gen/api.ts"
        ]
    );
    assert!(files[4].generated && files[5].generated && !files[3].generated);
}

#[test]
fn too_much_is_left_out_aloud() {
    let many: Vec<String> = (0..MAX_FILE_LINES + 1)
        .map(|n| format!("+line {n}"))
        .collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let small = "@@ -1 +20000 @@\n-a\n+#[allow(dead_code)]\n";
    let f = read(changed("a.rs", &(hunk(&many) + small)).as_bytes(), true).remove(0);
    assert_eq!((f.hunks.len(), f.left_out), (1, 1));
    assert_eq!(f.added as usize, MAX_FILE_LINES + 2);
    assert!(f.note.is_some());
}

#[test]
fn secrets_are_found_and_never_repeated() {
    let token = format!("ghp_{}", "k3J9sQ2mX7vB4nT8wR1zL6pY5cH0dF");
    let line = format!("+const T = \"{token}\";");
    let f = flags("src/a.ts", &[&line]);
    assert_eq!(f, [(FlagKind::Secret, "Looks like a GitHub token.".into())]);
    // Also in tests, unlike a password there.
    assert_eq!(kinds("tests/a.ts", &[&line]), [FlagKind::Secret]);
    let pass = "+password: \"q8Zk2Lw9Xv4Rt7Bn1Mc6\"";
    assert_eq!(kinds("config/prod.yml", &[pass]), [FlagKind::Secret]);
    assert_eq!(kinds("tests/prod.yml", &[pass]), []);
    let key = "MIIEpAIBAAKCAQEAx4UbaDzY5xjW6hc9jwN0mX33XpTDhVV5wXGE";
    let pem = [
        "+-----BEGIN RSA PRIVATE KEY-----",
        &format!("+{key}")[..],
        "+-----END RSA PRIVATE KEY-----",
    ];
    assert_eq!(kinds("deploy.pem", &pem), [FlagKind::Secret]);
    let url = "+DB=postgres://app:x9Kq27Lmz4@db.shop.io/main";
    assert_eq!(kinds("run.sh", &[url]), [FlagKind::Secret]);
    let new = format!(
        ":000000 100644 0 2 A\t.env\n\ndiff --git a/.env b/.env\n--- /dev/null\n+++ b/.env\n{}",
        hunk(&["+PORT=80"])
    );
    let f = read(new.as_bytes(), true);
    assert_eq!(f[0].flags[0].kind, FlagKind::Secret);

    // Removed, it is still in the history; unchanged, still in the file.
    let said = |lines: &[&str]| -> Vec<String> {
        let f = flags("src/a.ts", lines);
        f.into_iter().map(|(_, text)| text).collect()
    };
    let gone = line.replacen('+', "-", 1);
    let s = said(&[&gone, "+const T = load();"]);
    assert!(s.len() == 1 && s[0].contains("in git's history"), "{s:?}");
    let here = line.replacen('+', " ", 1);
    let s = said(&[&here, "+const U = 1;"]);
    assert_eq!(s, ["Looks like a GitHub token. It was here before."]);
    assert!(!s[0].contains(&token));
    // Only moved within the hunk: one word is enough.
    assert_eq!(said(&[&gone, "+const U = 1;", &line]).len(), 1);
    // A guess is not made about what was there before.
    let pass = " password: \"q8Zk2Lw9Xv4Rt7Bn1Mc6\"";
    assert_eq!(kinds("config/prod.yml", &[pass, "+a: 1"]), []);

    for none in [
        "+const token = await getToken(user);",
        "+password = os.environ[\"DB_PASSWORD_PRODUCTION1\"]",
        "+api_key: \"your-api-key-goes-here-12345\"",
        "+let token = \"ghp_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\";",
        "+if line.contains(\"-----BEGIN RSA PRIVATE KEY-----\") {",
        "+secret_name: my-service-secret-name-v2",
        "+postgres://postgres:postgres@localhost:5432/app",
        "+https://user:${PASSWORD}@host.example.org/x",
        "+tokenizer = \"cl100k_base_model_v2_large\"",
        "+integrity sha512-q8Zk2Lw9Xv4Rt7Bn1Mc6q8Zk2Lw9Xv4Rt7Bn1Mc6==",
        "+aws = \"AKIAIOSFODNN7EXAMPLE\"",
    ] {
        assert_eq!(kinds("config/app.yml", &[none]), [], "{none}");
    }
}

#[test]
fn tests_that_are_gone() {
    use FlagKind::TestRemoved;
    let rust = [
        " mod tests {",
        "-    #[test]",
        "-    fn it_adds() {",
        "-        assert_eq!(add(1, 2), 3);",
        "-    }",
    ];
    let f = flags("src/a.rs", &rust);
    assert_eq!(f, [(TestRemoved, "The test `it_adds` is gone.".into())]);
    for (path, lines) in [
        (
            "a.test.ts",
            &[
                "-it('adds', () => {",
                "-  expect(add(1, 2)).toBe(3);",
                "-});",
            ][..],
        ),
        (
            "test_a.py",
            &["-def test_adds():", "-    assert add(1, 2) == 3"],
        ),
        ("a_test.go", &["-func TestAdds(t *testing.T) {", "-}"]),
        (
            "src/test/ATest.java",
            &["-    @Test", "-    void adds() {", "-    }"],
        ),
        (
            "ATests.cs",
            &["-    [Fact]", "-    public void Adds() {", "-    }"],
        ),
        ("spec/a_spec.rb", &["-  it \"adds\" do", "-  end"]),
        (
            "tests/ATest.php",
            &["-    public function testAdds(): void", "-    {", "-    }"],
        ),
    ] {
        assert_eq!(kinds(path, lines), [TestRemoved], "{path}");
    }
    // Another name, or another place.
    let renamed = [
        "-    #[test]",
        "-    fn adds() {",
        "+    #[test]",
        "+    fn adds_two_numbers() {",
        " }",
    ];
    assert_eq!(kinds("src/a.rs", &renamed), []);
    let moved = [
        "-def test_adds():",
        "-    check(1)",
        " x",
        "+def test_adds():",
        "+    check(2)",
    ];
    assert_eq!(kinds("test_a.py", &moved), []);
    // A function that isn't a test.
    assert_eq!(kinds("src/a.rs", &["-fn helper() {", "-}"]), []);
}

#[test]
fn tests_that_are_skipped() {
    use FlagKind::TestSkipped;
    for (path, line) in [
        ("src/a.rs", "+    #[ignore = \"slow\"]"),
        ("a.test.ts", "+it.skip('adds', () => {"),
        ("a.spec.js", "+  describe.only('all', () => {"),
        ("test_a.py", "+@pytest.mark.skip(reason=\"flaky\")"),
        ("a_test.go", "+\tt.Skip(\"later\")"),
        ("src/test/ATest.java", "+    @Disabled"),
        ("ATests.cs", "+    [Fact(Skip = \"later\")]"),
        ("spec/a_spec.rb", "+  xit \"adds\" do"),
        ("tests/ATest.php", "+    $this->markTestSkipped('x');"),
    ] {
        assert_eq!(kinds(path, &[line]), [TestSkipped], "{path}");
    }
    for (path, lines) in [
        // It was skipped before.
        (
            "a.test.ts",
            &["-it.skip('adds', () => {", "+it.skip('adds two', () => {"][..],
        ),
        (
            "a_test.go",
            &["+\tif testing.Short() {", "+\t\tt.Skip(\"slow\")", "+\t}"],
        ),
        ("src/list.ts", &["+  rows.skip(10);"]),
        (
            "a.test.ts",
            &["+  const s = \"it.skip(\";", "+  // it.skip( is bad"],
        ),
        ("src/a.rs", &["+    let s = \"#[ignore]\";"]),
    ] {
        assert_eq!(kinds(path, lines), [], "{path} {lines:?}");
    }
}

#[test]
fn tests_that_check_less() {
    use FlagKind::TestWeaker;
    for (path, lines) in [
        (
            "a.test.ts",
            &[
                " it('adds', () => {",
                "-  expect(add(1, 2)).toBe(3);",
                "+  add(1, 2);",
            ][..],
        ),
        (
            "a.test.ts",
            &[
                "-  expect(user).toEqual(ann);",
                "+  expect(user).toBeDefined();",
            ],
        ),
        (
            "tests/a.rs",
            &["-    assert_eq!(add(1, 2), 3);", "+    assert!(true);"],
        ),
        ("test_a.py", &["-    assert total == 3", "+    pass"]),
    ] {
        let k = kinds(path, lines);
        assert!(
            !k.is_empty() && k.iter().all(|k| *k == TestWeaker),
            "{path} {k:?}"
        );
    }
    for (path, lines) in [
        // Three written as one.
        (
            "tests/a.rs",
            &[
                "-assert_eq!(a, 1);",
                "-assert_eq!(b, 2);",
                "-assert_eq!(c, 3);",
                "+assert_eq!((a, b, c), (1, 2, 3));",
            ][..],
        ),
        ("tests/a.rs", &["-assert_eq!(a, 1);", "+assert_eq!(a, 2);"]),
        // No test.
        (
            "src/a.rs",
            &["-    assert!(n > 0);", "+    let n = n.max(1);"],
        ),
    ] {
        assert_eq!(kinds(path, lines), [], "{path} {lines:?}");
    }
}

#[test]
fn checks_that_are_switched_off() {
    use FlagKind::CheckOff;
    for (path, line) in [
        ("src/a.rs", "+#[allow(clippy::unwrap_used)]"),
        ("src/a.ts", "+// @ts-ignore"),
        ("src/a.ts", "+/* eslint-disable no-console */"),
        ("a.py", "+import x  # type: ignore"),
        ("a.go", "+\tx := f() //nolint:errcheck"),
        ("A.java", "+    @SuppressWarnings(\"unchecked\")"),
        ("A.cs", "+#pragma warning disable CS8618"),
        ("a.rb", "+  # rubocop:disable Metrics/MethodLength"),
        ("a.php", "+    // @phpstan-ignore-next-line"),
        ("a.py", "+r = requests.get(url, verify=False)"),
        ("a.go", "+\tc := &tls.Config{InsecureSkipVerify: true}"),
    ] {
        assert_eq!(kinds(path, &[line]), [CheckOff], "{path} {line}");
    }
    for (path, lines) in [
        (
            "src/a.rs",
            &["-#[allow(dead_code)]", "+#[allow(dead_code)] // for x"][..],
        ),
        ("src/a.ts", &["+const s = \"// @ts-ignore\";"]),
        ("src/a.ts", &["+// We don't use eslint-disable here."]),
        ("notes.md", &["+Use `# noqa` rarely."]),
    ] {
        assert_eq!(kinds(path, lines), [], "{path} {lines:?}");
    }
}

#[test]
fn errors_that_nobody_hears_of() {
    use FlagKind::ErrorHidden;
    for (path, lines) in [
        ("a.ts", &["+try { go(); } catch {}"][..]),
        ("a.ts", &["+  } catch (e) {", "+  }"]),
        ("a.js", &["+load().catch(() => {});"]),
        ("a.py", &["+    except Exception:", "+        pass"]),
        ("a.go", &["+\tif err != nil {", "+\t}"]),
        (
            "A.java",
            &["+        } catch (IOException e) {", "+        }"],
        ),
        ("a.rb", &["+  rescue StandardError", "+  end"]),
        ("a.rs", &["+        Err(_) => {}"]),
    ] {
        assert_eq!(kinds(path, lines), [ErrorHidden], "{path} {lines:?}");
    }
    for (path, lines) in [
        (
            "a.ts",
            &["+  } catch (e) {", "+    // The file is optional.", "+  }"][..],
        ),
        ("a.ts", &["+  } catch (e) {", "+    log(e);", "+  }"]),
        ("a.py", &["+    except KeyError:", "+        return None"]),
        ("a.go", &["+\tif err != nil {", "+\t\treturn err", "+\t}"]),
        ("a.rs", &["+    let _ = tx.send(());"]),
        ("a.test.ts", &["+try { go(); } catch {}"]),
    ] {
        assert_eq!(kinds(path, lines), [], "{path} {lines:?}");
    }
}

#[test]
fn dependencies_by_name() {
    let text = |path: &str, lines: &[&str]| -> Vec<String> {
        flags(path, lines).into_iter().map(|f| f.1).collect()
    };
    assert_eq!(
        text(
            "Cargo.toml",
            &[
                " [dependencies]",
                "+left = \"1.2\"",
                "+right = { version = \"3\" }"
            ]
        ),
        ["New dependencies: `left`, `right`."]
    );
    assert_eq!(
        text(
            "web/package.json",
            &[
                "-    \"react\": \"^18.0.0\",",
                "+    \"react\": \"^19.0.0\","
            ]
        ),
        ["Another version of `react`."]
    );
    for (path, line) in [
        ("go.mod", "+\tgithub.com/a/b v1.2.3"),
        ("requirements.txt", "+requests>=2"),
        ("pyproject.toml", "+    \"httpx>=0.27\","),
        ("Gemfile", "+gem \"rails\", \"~> 7\""),
        ("build.gradle.kts", "+    implementation(\"a.b:c:1.0\")"),
        (
            "A.csproj",
            "+    <PackageReference Include=\"X\" Version=\"1\" />",
        ),
    ] {
        assert_eq!(kinds(path, &[line]), [FlagKind::Dependency], "{path}");
    }
    for (path, lines) in [
        (
            "Cargo.toml",
            &["-version = \"0.1.0\"", "+version = \"0.2.0\""][..],
        ),
        (
            "Cargo.toml",
            &["+edition = \"2024\"", "+core = { path = \"../core\" }"],
        ),
        (
            "package.json",
            &["+  \"version\": \"2.0.0\",", "+    \"dev\": \"vite\","],
        ),
        ("package.json", &[" \"scripts\": {", "+    \"x\": \"1\","]),
        ("go.mod", &["+\tgithub.com/a/b v1.2.3 // indirect"]),
    ] {
        assert_eq!(kinds(path, lines), [], "{path} {lines:?}");
    }
}

#[test]
fn files_with_a_meaning() {
    use FlagKind::*;
    for (path, line, want) in [
        (".github/workflows/ci.yml", "+  run: x", &[Pipeline][..]),
        (".husky/pre-commit", "+npm test", &[Pipeline]),
        (".claude/settings.json", "+{}", &[Pipeline]),
        ("Dockerfile", "+RUN x", &[Pipeline]),
        (
            "package.json",
            "+    \"postinstall\": \"node x.js\",",
            &[Pipeline],
        ),
        (
            "db/migrations/002_x.sql",
            "+ALTER TABLE a ADD b INT;",
            &[Database],
        ),
        ("prisma/schema.prisma", "+  name String", &[Database]),
        (
            "src/store.rs",
            "+    ALTER TABLE a ADD COLUMN b;",
            &[Database],
        ),
        ("src/a.rs", "+// Drop table a from the list", &[]),
        ("query.sql", "+SELECT * FROM a;", &[]),
        ("src/versions/a.ts", "+export const a = 1;", &[]),
    ] {
        assert_eq!(kinds(path, &[line]), want, "{path}");
    }
    let f = flags("db/migrations/003_y.sql", &["+DROP TABLE users;"]);
    assert_eq!(f, [(Database, "Deletes data for good.".into())]);
}

#[test]
fn what_is_not_finished() {
    use FlagKind::Unfinished;
    for (path, line) in [
        ("a.rs", "+    todo!()"),
        ("a.rs", "+    // TODO: the rest"),
        ("a.ts", "+  throw new Error(\"Not implemented\");"),
        (
            "a.py",
            "+    # In a real implementation this would call the API",
        ),
        ("A.cs", "+    throw new NotImplementedException();"),
        ("a.go", "+\tpanic(\"not implemented\")"),
    ] {
        assert_eq!(kinds(path, &[line]), [Unfinished], "{path} {line}");
    }
    for (path, lines) in [
        ("a.ts", &["+<input placeholder=\"Name\" />"][..]),
        (
            "a.ts",
            &["+const TODO = load();", "+// Shows the todo list."],
        ),
        ("a.rs", &["-// TODO: this", "+// TODO: this one"]),
        ("a.md", &["+TODO: write"]),
        ("a.py", &["+    raise NotImplementedError"]),
    ] {
        assert_eq!(kinds(path, lines), [], "{path} {lines:?}");
    }
}

#[test]
fn a_moved_line_is_no_news() {
    let l = "#[allow(clippy::too_many_arguments)]";
    let f = kinds("a.rs", &[&format!("-{l}"), " fn a() {}", &format!("+{l}")]);
    assert_eq!(f, []);
}

// ------------------------------------------------------------ what was said

fn user(t: &str) -> serde_json::Value {
    json!({"type": "mellifer_user", "text": t})
}

fn says(t: &str) -> serde_json::Value {
    json!({"type": "assistant", "parent_tool_use_id": null,
           "message": {"content": [{"type": "text", "text": t}]}})
}

fn calls(id: &str, name: &str, input: serde_json::Value) -> serde_json::Value {
    json!({"type": "assistant", "parent_tool_use_id": null,
           "message": {"content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}})
}

fn result(id: &str, bad: bool, text: &str, more: serde_json::Value) -> serde_json::Value {
    json!({"type": "user", "tool_use_result": more, "message": {"content": [
        {"type": "tool_result", "tool_use_id": id, "is_error": bad, "content": text}]}})
}

fn chat(events: &[serde_json::Value]) -> Chat {
    let mut c = Chat::new("/w/shop");
    for (i, e) in events.iter().enumerate() {
        c.see(i as i64 + 1, e);
    }
    c
}

fn claimed(events: &[serde_json::Value]) -> Vec<(Found, String, Option<i64>)> {
    let c = chat(events).claims();
    c.into_iter().map(|c| (c.found, c.text, c.event)).collect()
}

fn bash(id: &str, cmd: &str, bad: bool, out: &str) -> [serde_json::Value; 2] {
    [
        calls(id, "Bash", json!({"command": cmd})),
        result(id, bad, out, json!({})),
    ]
}

fn edit(id: &str, path: &str, old: &str, new: &str) -> [serde_json::Value; 2] {
    let input = json!({"file_path": path, "old_string": old, "new_string": new});
    [calls(id, "Edit", input), result(id, false, "ok", json!({}))]
}

#[test]
fn what_it_says_against_what_it_ran() {
    let pass = bash("1", "cargo test 2>&1", false, "ok");
    let fail = bash("1", "cargo test 2>&1", true, "Exit code 101\nerror");
    let change = edit("2", "/w/shop/src/a.rs", "a", "b");
    let notes = edit("3", "/w/shop/README.md", "a", "b");
    let done = [says("Done. All tests pass.")];
    let all = |parts: &[&[serde_json::Value]]| claimed(&parts.concat());

    let c = all(&[&pass, &done]);
    assert_eq!((c[0].0, c[0].2), (Found::Shown, Some(1)));
    assert_eq!(
        c[0].1,
        "It ran `cargo test`, which ended well. It changed no file after that."
    );
    let c = all(&[&pass, &notes, &done]);
    assert_eq!(c[0].0, Found::Shown);
    assert!(c[0].1.contains("README.md"), "{}", c[0].1);
    let c = all(&[&pass, &change, &done]);
    assert_eq!(c[0].0, Found::Outdated);
    assert!(c[0].1.contains("`src/a.rs`"), "{}", c[0].1);
    let c = all(&[&fail, &change, &done]);
    assert_eq!(c[0].0, Found::Failed);
    assert!(c[0].1.contains("didn't run it again"), "{}", c[0].1);
    let c = all(&[&change, &done]);
    assert_eq!((c[0].0, c[0].2), (Found::NotShown, None));
    let one = bash("1", "cargo test -p core", false, "ok");
    let c = all(&[&one, &done]);
    assert_eq!(c[0].0, Found::NotShown);
    assert!(c[0].1.contains("only `cargo test -p core`"), "{}", c[0].1);

    // Not sure: nothing.
    let script = bash("1", "./scripts/check.sh", false, "ok");
    let hidden = bash("1", "cargo test 2>&1 | tail -1", false, "");
    let late = bash("4", "python gen.py", false, "");
    let helper = [
        calls("1", "Agent", json!({"prompt": "run the tests"})),
        result("1", false, "They pass.", json!({})),
    ];
    let denied = bash("1", "cargo test", true, "Permission denied");
    let two = bash("5", "cargo test -p app", false, "ok");
    for parts in [
        &[&script[..], &done][..],
        &[&hidden, &done],
        &[&pass, &late, &done],
        &[&helper, &done],
        &[&denied, &done],
        &[&one, &two, &done],
        &[&pass, &[says("I changed the parser.")]],
    ] {
        assert_eq!(all(parts), [], "{parts:?}");
    }
    // Only the last answer counts.
    let c = all(&[&pass, &done, &[user("thanks")], &[says("Welcome.")]]);
    assert_eq!(c, []);
}

#[test]
fn codex_says_and_runs() {
    let item = |i| json!({"method": "item/completed", "params": {"item": i}});
    let run = |code| {
        item(
            json!({"type": "commandExecution", "command": "bash -lc 'npm test'",
                    "status": if code == 0 { "completed" } else { "failed" }, "exitCode": code,
                    "aggregatedOutput": ""}),
        )
    };
    let say = item(json!({"type": "agentMessage", "text": "The tests pass now."}));
    assert_eq!(claimed(&[run(0), say.clone()])[0].0, Found::Shown);
    assert_eq!(claimed(&[run(1), say.clone()])[0].0, Found::Failed);
    let file = item(
        json!({"type": "fileChange", "status": "completed", "changes": [
        {"path": "/w/shop/a.js", "kind": {"type": "update"}, "diff": "@@ -1 +1 @@\n-let total = 1\n+let total = 2\n"}]}),
    );
    let events = [user("Fix it"), run(0), file, say];
    assert_eq!(claimed(&events)[0].0, Found::Outdated);
    let f = one("a.js", &["-let total = 1", "+let total = 2"]);
    let why = chat(&events).why("a.js", &f.hunks[0]).unwrap();
    assert_eq!((why.event, &why.asked[..]), (3, "Fix it"));
}

#[test]
fn who_wrote_a_hunk() {
    let file = |lines: &[&str]| one("src/a.rs", lines).hunks.remove(0);
    let events: Vec<serde_json::Value> = [
        vec![user("Make it\nfaster"), says("I cache the total.")],
        edit("1", "/w/shop/src/a.rs", "total = sum(rows);", "total = cached_sum(rows);\n    log(total);").to_vec(),
        vec![says("And a limit.")],
        edit("2", "/w/shop/src/a.rs", "fn go() {", "fn go() {\n    let limit = settings.limit;").to_vec(),
        // One that failed wrote nothing.
        vec![
            calls("3", "Edit", json!({"file_path": "/w/shop/src/a.rs", "old_string": "x", "new_string": "    never_written(1);"})),
            result("3", true, "not found", json!({})),
        ],
    ]
    .concat();
    let c = chat(&events);
    let w = c
        .why(
            "src/a.rs",
            &file(&[
                "-    let total = sum(rows);",
                "+    let total = cached_sum(rows);",
                "+    log(total);",
            ]),
        )
        .unwrap();
    assert_eq!(
        (w.event, &w.said[..], &w.asked[..]),
        (3, "I cache the total.", "Make it faster")
    );
    let w = c.why(
        "src/a.rs",
        &file(&[" fn go() {", "+    let limit = settings.limit;"]),
    );
    assert_eq!(w.unwrap().event, 6);
    // Somebody else, another file, two steps in one hunk, too little to say.
    for lines in [
        &["+    never_written(1);"][..],
        &["+    let limit = settings.limit;", "+    mine();"],
        &["+    let limit = settings.limit;", " x", "+    log(total);"],
        &["+}"],
    ] {
        assert_eq!(c.why("src/a.rs", &file(lines)), None, "{lines:?}");
    }
    assert_eq!(
        c.why("src/b.rs", &file(&["+    let limit = settings.limit;"])),
        None
    );
    // Written twice in the same words: nobody knows which it is.
    let twice = [
        &events[..],
        &edit(
            "9",
            "/w/shop/src/a.rs",
            "fn b() {",
            "fn b() {\n    let limit = settings.limit;",
        ),
    ]
    .concat();
    let h = file(&["+    let limit = settings.limit;"]);
    assert_eq!(chat(&twice).why("src/a.rs", &h), None);
}

#[test]
fn a_recorded_run() {
    let raw = include_str!("../../../../tests/fixtures/claude/fix-bug.jsonl");
    let events: Vec<serde_json::Value> = raw
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let changed = events
        .iter()
        .filter_map(|e| {
            e.pointer("/tool_use_result/bashEditDiff/changedFiles/0")?
                .as_str()
        })
        .next()
        .unwrap();
    let mut c = Chat::new(changed.strip_suffix("/calc.py").unwrap());
    for (i, e) in events.iter().enumerate() {
        c.see(i as i64 + 1, e);
    }
    // The command that changed the file with sed.
    let f = one(
        "calc.py",
        &[
            "-    return sum(xs) / (len(xs) + 1)",
            "+    return sum(xs) / len(xs)",
        ],
    );
    let why = c.why("calc.py", &f.hunks[0]).unwrap();
    assert_eq!(events[why.event as usize - 1]["type"], "assistant");
}
