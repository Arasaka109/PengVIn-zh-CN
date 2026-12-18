use std::os::unix::fs::symlink;

use rustix::fs::{CWD, FileType, mknodat};

use super::*;

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image::GrayImage::new(width, height)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn fifo(path: &Path) {
    mknodat(CWD, path, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0).unwrap();
}

#[test]
fn a_readme_is_found_by_the_hosts_folder_rule_then_beside_the_library() {
    const PACKAGE: bool = true;
    const LOOSE: bool = false;
    // (library, packaged, files there) -> README
    let cases: [(&str, bool, &[&str], Option<&str>); 8] = [
        (
            "pack/mod.so",
            PACKAGE,
            &["pack/README.md", "pack/mod.md"],
            Some("pack/README.md"),
        ),
        (
            "pack/mod.so",
            PACKAGE,
            &["pack/mod.md", ".pengvin/data/pack/README.md"],
            None,
        ),
        (
            "Mod.so",
            LOOSE,
            &[".pengvin/data/Mod/README.md", "Mod.md"],
            Some(".pengvin/data/Mod/README.md"),
        ),
        (
            "Mod.so.disabled",
            LOOSE,
            &[".pengvin/data/Mod/README.md"],
            Some(".pengvin/data/Mod/README.md"),
        ),
        (
            "Mod.so",
            LOOSE,
            &[".pengvin/data/Mod/Readme.MD"],
            Some(".pengvin/data/Mod/Readme.MD"),
        ),
        (
            "Mod.so",
            LOOSE,
            &[".pengvin/data/Mod/Readme.md", ".pengvin/data/Mod/README.md"],
            Some(".pengvin/data/Mod/README.md"),
        ),
        (
            "Mod.so",
            LOOSE,
            &[".pengvin/data/Other/README.md", "Other.md", "README.md"],
            None,
        ),
        ("Mod.so.disabled", LOOSE, &["Mod.md"], Some("Mod.md")),
    ];
    for (library, packaged, files, want) in cases {
        let root = tempfile::tempdir().unwrap();
        for file in files {
            write(&root.path().join(file), "text");
        }
        let name = Path::new(library).file_name().unwrap().to_str().unwrap();
        let enabled = !name.ends_with(".disabled");
        let item = ModFile {
            path: root.path().join(library),
            mod_id: None,
            enabled,
            packaged,
            manifest_name: String::new(),
            manifest_author: String::new(),
            manifest_version: String::new(),
            manifest_description: String::new(),
            problem: String::new(),
            network: false,
            windows: false,
        };
        assert_eq!(
            find(root.path(), &item),
            want.map(|file| root.path().join(file)),
            "{library} among {files:?}"
        );
    }
}

/// A block as one line: its quote bars, kind, level, `#` for a table's heading row, `=` when it is
/// centred, mark and text.
fn line(block: &Block) -> String {
    let text = if block.kind == BlockKind::Picture {
        &block.plain
    } else {
        &block.text
    };
    let cells = block.cells.join("|");
    format!(
        "{}{:?}{}{}{} {}[{text}{cells}]",
        ">".repeat(block.quote),
        block.kind,
        block.level,
        if block.head { "#" } else { "" },
        if block.centred { "=" } else { "" },
        block.mark
    )
    .replace(PAD, "")
}

fn lines(text: &str) -> Vec<String> {
    let mut pictures = |dest: &str| (dest == "a.png").then(|| Picture::new(1, 1));
    parse(text, &mut pictures).iter().map(line).collect()
}

#[test]
fn every_part_of_a_readme_becomes_a_block() {
    let cases: [(&str, &[&str]); 28] = [
        (
            "# One\n\ntext",
            &["Heading1 [**One**]", "Paragraph0 [text]"],
        ),
        (
            "Three\n---\n### Four",
            &["Heading2 [**Three**]", "Heading3 [**Four**]"],
        ),
        ("one\ntwo  \nthree", &["Paragraph0 [one two\\\nthree]"]),
        (
            "- a\n- b\n  - c",
            &["Item0 •[a]", "Item0 •[b]", "Item1 •[c]"],
        ),
        ("3. a\n4. b", &["Item0 3.[a]", "Item0 4.[b]"]),
        (
            "- a\n\n  b\n- c",
            &["Item0 •[a]", "Item0 [b]", "Item0 •[c]"],
        ),
        (
            "- [x] a\n- [ ] b",
            &["Item0 •[\\[x\\] a]", "Item0 •[\\[ \\] b]"],
        ),
        ("```c\n*a*\n\n  b\n```", &["Code0 [*a*\n\n  b]"]),
        ("- a\n\n  ```\n  b\n  ```", &["Item0 •[a]", "Code1 [b]"]),
        (
            "> a\n>\n> > b\n\nc",
            &[">Paragraph0 [a]", ">>Paragraph0 [b]", "Paragraph0 [c]"],
        ),
        (
            "> [!NOTE]\n> a",
            &[">Paragraph0 [**Note**]", ">Paragraph0 [a]"],
        ),
        (
            "a\n\n---\n\nb",
            &["Paragraph0 [a]", "Rule0 []", "Paragraph0 [b]"],
        ),
        (
            "a ![b](a.png) c",
            &["Paragraph0 [a]", "Picture0 [b]", "Paragraph0 [c]"],
        ),
        ("a ![b *c*](gone.png) d", &["Paragraph0 [a b c d]"]),
        (
            "|a|b|\n|-|-|\n|`c`|![d](a.png)|\n|e|",
            &["Row0# [**a**|**b**]", "Row0 [`c`|d]", "Row0 [e|]"],
        ),
        (
            "- a\n\n  |b|\n  |-|\n  |c|",
            &["Item0 •[a]", "Row1# [**b**]", "Row1 [c]"],
        ),
        (
            "![a](https://x.y/a.png) ![](http://x.y/b.png)",
            &["Paragraph0 [[a](<https://x.y/a.png>) [Picture](<http://x.y/b.png>)]"],
        ),
        (
            "[![a](https://x.y/a.png)](https://z.w) [![b](https://x.y/b.png)](c.md)",
            &["Paragraph0 [[a](<https://z.w>) b]"],
        ),
        (
            "<h2 align=\"center\">a</h2>\n<!-- b -->\n\nc",
            &["Heading2= [**a**]", "Paragraph0 [c]"],
        ),
        (
            "<p align=center>a<p>b</p>\n\n<p align='Center'>c\n\nd",
            &["Paragraph0= [a]", "Paragraph0 [b]", "Paragraph0= [c]", "Paragraph0 [d]"],
        ),
        (
            "<div align=\"center\">\n\n![a](a.png)\n\n<div>\n\nb\n\n</div>\n\nc\n\n</div>\n\nd",
            &["Picture0= [a]", "Paragraph0= [b]", "Paragraph0= [c]", "Paragraph0 [d]"],
        ),
        (
            "<center>a<div align=left>b</div></center>c",
            &["Paragraph0= [a]", "Paragraph0 [b]", "Paragraph0 [c]"],
        ),
        (
            "<p><img alt='b > c' src=\"a.png\"><br>d</p>",
            &["Picture0 [b > c]", "Paragraph0 [d]"],
        ),
        (
            "<script>bad()</script>\n\na <b>b</b> <x-y>c</x-y>",
            &["Paragraph0 [a **b** c]"],
        ),
        (
            "<ul><li>a</li><li>b &lt;</li></ul>",
            &["Item0 •[a]", "Item0 •[b \\<]"],
        ),
        ("<b>a\n\nb", &["Paragraph0 [**a**]", "Paragraph0 [b]"]),
        ("<img\n\n<", &["Paragraph0 [\\<img]", "Paragraph0 [\\<]"]),
        ("", &[]),
    ];
    for (text, want) in cases {
        assert_eq!(lines(text), want, "{text:?}");
    }
}

#[test]
fn nesting_and_columns_stop_where_the_page_can_still_show_them() {
    let deep = MAX_DEPTH + 4;
    let list: String = (0..deep)
        .map(|depth| format!("{}- a\n", "  ".repeat(depth)))
        .collect();
    let row = format!("|{}\n", "a|".repeat(MAX_COLUMNS + 4));
    let cases = [
        (format!("{} a", ">".repeat(deep)), (0, MAX_DEPTH, 0)),
        (list, (MAX_DEPTH, 0, 0)),
        (
            format!("{row}{}", row.replace('a', "-")),
            (0, 0, MAX_COLUMNS),
        ),
    ];
    for (text, want) in cases {
        let blocks = parse(&text, &mut |_| None);
        let last = blocks.last().unwrap();
        assert_eq!((last.level, last.quote, last.cells.len()), want, "{text}");
    }
}

#[test]
fn inline_styles_come_out_as_markdown_slint_reads_back() {
    let cases = [
        ("*a* **b** ~~c~~ `d`", "*a* **b** ~~c~~ `d`"),
        ("**a *b* c**", "**a *b* c**"),
        (
            "[**a** b](https://x.y/?q=1&r)",
            "**[a](<https://x.y/?q=1&amp;r>)** [b](<https://x.y/?q=1&amp;r>)",
        ),
        ("[~~a~~](https://x.y)", "~~[a](<https://x.y>)~~"),
        ("[a](other.md) [b](javascript:c)", "a b"),
        ("<https://x.y>", "[https\\:\\/\\/x\\.y](<https://x.y>)"),
        ("a\\*b\\* <u>c", "a\\*b\\* c"),
        ("`` a`b ``", "``a`b``"),
        ("a**b**c*d*e", "a**b**c*d*e"),
        ("{0} \u{e541}a", "\\{0\\} a"),
    ];
    for (text, want) in cases {
        let blocks = parse(text, &mut |_| None);
        assert_eq!(
            blocks
                .iter()
                .map(|block| block.text.replace(PAD, ""))
                .collect::<Vec<_>>(),
            [want],
            "{text:?}"
        );
        assert!(StyledText::from_markdown(want).is_ok(), "{text:?}");
    }
    let hostile = [
        "a<b>(b)</b>c",
        "a<i>(b)</i>c",
        "*_a_*b",
        "**`a`**b**c**",
        "~a~~b~~~",
        "***a** b*c",
        "[a](https://x.y)(b)",
        "_a_b_",
        "&amp;amp; 1. a",
        "<font color='x'>a",
    ];
    for text in hostile {
        for block in parse(text, &mut |_| None) {
            assert_eq!(read_back(&block.text), block.plain, "{text:?}");
            assert!(StyledText::from_markdown(&block.text).is_ok(), "{text:?}");
        }
    }
}

#[test]
fn a_picture_is_as_large_as_its_tag_asks() {
    let cases = [
        ("", (80.0, 0.0)),
        ("width=40", (40.0, 0.0)),
        ("width='40px' height=1", (40.0, 0.0)),
        ("height=10", (20.0, 0.0)),
        ("width='50%'", (80.0, 0.5)),
        ("width='400%'", (80.0, 1.0)),
        ("width=0 height=auto", (80.0, 0.0)),
        ("width=nan", (80.0, 0.0)),
        ("width='-5%'", (80.0, 0.0)),
    ];
    for (asks, want) in cases {
        let blocks = parse(&format!("<img src=a.png {asks}>"), &mut |_| {
            Some(Picture::new(80, 40))
        });
        let [block] = blocks.try_into().ok().unwrap();
        let row = block.row();
        assert_eq!((row.width, row.share), want, "{asks:?}");
    }
}

#[test]
fn only_a_web_address_is_a_link() {
    let cases = [
        ("https://example.com/a?b#c", true),
        ("HTTP://example.com", true),
        ("file:///etc/passwd", false),
        ("steam://run/1", false),
        ("javascript://x", false),
        ("//example.com", false),
        ("docs/more.md", false),
        ("https://a b", false),
        ("https://a\n", false),
    ];
    for (link, want) in cases {
        assert_eq!(web(link), want, "{link:?}");
    }
}

#[test]
fn a_picture_is_read_only_from_the_readmes_own_folder() {
    let home = tempfile::tempdir().unwrap();
    let outside = home.path().join("outside.png");
    let own = home.path().join("own");
    write(&outside, png(4, 2));
    write(&own.join("in side.png"), png(4, 2));
    write(&own.join("sub/a.png"), png(4, 2));
    write(&own.join("wide.png"), png(MAX_SIDE + 1, 1));
    write(&own.join("large.png"), png(SHOWN_SIDE * 2, 4));
    write(&own.join("text.png"), "not a picture");
    write(&own.join("heavy.png"), png(4, 2));
    File::options()
        .write(true)
        .open(own.join("heavy.png"))
        .unwrap()
        .set_len(MAX_PICTURE + 1)
        .unwrap();
    symlink(&outside, own.join("link.png")).unwrap();
    symlink(home.path(), own.join("up")).unwrap();
    symlink("sub/a.png", own.join("near.png")).unwrap();
    fifo(&own.join("pipe.png"));
    let folder = File::open(&own).unwrap();
    let absolute = outside.to_str().unwrap();
    let cases = [
        ("in%20side.png", Some((4, 2))),
        ("./sub/a.png?raw=true#x", Some((4, 2))),
        ("sub/../sub/a.png", Some((4, 2))),
        ("near.png", Some((4, 2))),
        ("large.png", Some((SHOWN_SIDE, 2))),
        ("../outside.png", None),
        ("%2e%2e/outside.png", None),
        ("sub/../../outside.png", None),
        (absolute, None),
        ("link.png", None),
        ("up/outside.png", None),
        ("wide.png", None),
        ("heavy.png", None),
        ("text.png", None),
        ("pipe.png", None),
        ("sub", None),
        ("", None),
        ("https://example.com/a.png", None),
        ("data:image/png;base64,AAAA", None),
        ("%", None),
        ("%zz%", None),
    ];
    for (dest, want) in cases {
        assert_eq!(
            picture(&folder, dest).map(|picture| (picture.width(), picture.height())),
            want,
            "{dest:?}"
        );
    }
}

#[test]
fn a_readme_that_is_no_ordinary_file_shows_nothing_and_a_long_one_its_start() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("own/README.md");
    write(&home.path().join("secret"), "secret");
    write(&home.path().join("own/a.png"), png(1, 1));
    let many = format!("{}\n", "![a](a.png)\n\n".repeat(MAX_PICTURES + 1));
    // (how the README is made, its blocks)
    let cases: [(&dyn Fn(), Option<usize>); 9] = [
        (&|| write(&path, "\u{feff}# a\n\nb"), Some(2)),
        (&|| write(&path, b"a \xff b"), Some(1)),
        (
            &|| write(&path, "a\n\n".repeat(MAX_BLOCKS + 1)),
            Some(MAX_BLOCKS),
        ),
        (
            &|| {
                write(
                    &path,
                    [" ".repeat(MAX_TEXT as usize).as_bytes(), b"\n\na"].concat(),
                )
            },
            Some(0),
        ),
        (
            &|| write(&path, "<hr>".repeat(MAX_BLOCKS + 1)),
            Some(MAX_BLOCKS),
        ),
        (&|| write(&path, &many), Some(MAX_PICTURES + 1)),
        (&|| symlink("../secret", &path).unwrap(), None),
        (&|| fifo(&path), None),
        (&|| fs::create_dir(&path).unwrap(), None),
    ];
    for (case, (make, want)) in cases.iter().enumerate() {
        let _ = fs::remove_file(&path);
        make();
        let read = super::read(&path, None, false);
        assert_eq!(
            read.as_ref().map(|(_, blocks, _)| blocks.len()),
            *want,
            "case {case}"
        );
        let Some((stamp, blocks, _)) = read else {
            continue;
        };
        assert!(
            blocks
                .iter()
                .filter(|block| block.kind == BlockKind::Picture)
                .count()
                <= MAX_PICTURES,
            "case {case}"
        );
        assert!(
            super::read(&path, Some(&stamp), false).is_none(),
            "case {case}: read twice"
        );
    }
    fs::remove_dir(&path).unwrap();
    write(&path, "x".repeat(MAX_BLOCK + 1));
    assert_eq!(super::read(&path, None, false).unwrap().1[0].text.len(), MAX_BLOCK);
}

#[test]
fn the_pictures_beside_a_readme_are_its_own_png_and_jpeg_files_by_name() {
    let home = tempfile::tempdir().unwrap();
    let outside = home.path().join("outside");
    write(&outside.join("a.png"), png(9, 9));
    let own = home.path().join("own");
    let images = own.join(IMAGES);
    let jpeg = |width, height| {
        let mut bytes = Cursor::new(Vec::new());
        image::GrayImage::new(width, height).write_to(&mut bytes, image::ImageFormat::Jpeg).unwrap();
        bytes.into_inner()
    };
    // (what is in `images/`, whether the page asks for them, the pictures' sizes)
    let cases: [(&str, &dyn Fn(), bool, Vec<(u32, u32)>); 6] = [
        (
            "by name, pictures only",
            &|| {
                write(&images.join("b.png"), png(2, 1));
                write(&images.join("a.jpeg"), jpeg(1, 1));
                write(&images.join("C.PNG"), png(3, 1));
                write(&images.join("d.gif"), png(4, 1));
                write(&images.join("e.txt"), png(5, 1));
            },
            true,
            vec![(3, 1), (1, 1), (2, 1)],
        ),
        (
            "one that can't be read or leads out is left out",
            &|| {
                write(&images.join("a.png"), "not a picture");
                symlink(outside.join("a.png"), images.join("b.png")).unwrap();
                write(&images.join("c.jpg"), jpeg(1, 2));
            },
            true,
            vec![(1, 2)],
        ),
        (
            "only the first are tried",
            &|| {
                for n in 0..=MAX_GALLERY {
                    write(&images.join(format!("{n}.png")), png(n as u32 + 1, 1));
                }
            },
            true,
            (1..=MAX_GALLERY as u32).map(|width| (width, 1)).collect(),
        ),
        (
            "a folder that leads out",
            &|| {
                fs::create_dir_all(&own).unwrap();
                symlink(&outside, &images).unwrap();
            },
            true,
            vec![],
        ),
        ("no folder", &|| fs::create_dir_all(&own).unwrap(), true, vec![]),
        ("not asked for", &|| write(&images.join("a.png"), png(1, 1)), false, vec![]),
    ];
    for (name, make, gallery, want) in cases {
        let _ = fs::remove_dir_all(&own);
        make();
        write(&own.join("README.md"), "text");
        let (_, _, pictures) = super::read(&own.join("README.md"), None, gallery).unwrap();
        let sizes: Vec<_> = pictures.iter().map(|picture| (picture.width(), picture.height())).collect();
        assert_eq!(sizes, want, "{name}");
    }
}
