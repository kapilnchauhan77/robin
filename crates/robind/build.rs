use std::env;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;

#[path = "src/risk_words_dictionary.rs"]
mod dictionary;

// The dictionary uses visible characters only. Check both the source and its decomposed forms.
fn dictionary_invisible(c: char) -> bool {
    assert!(
        c.is_ascii()
            || matches!(c, '\u{c0}'..='\u{ff}' | '\u{300}'..='\u{34e}' | '\u{900}'..='\u{97f}'
                | '\u{1100}'..='\u{115e}' | '\u{1161}'..='\u{11ff}' | '\u{3000}'..='\u{30ff}'
                | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7a3}'),
        "unsupported code point in the risk dictionary: U+{:04X}",
        u32::from(c)
    );
    false
}

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=src/risk_words_dictionary.rs");
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    let mut output = BufWriter::new(File::create(output.join("risk_words_index.rs"))?);
    let mut index: Vec<_> = dictionary::construct_entries(dictionary_invisible).into_iter().collect();
    index.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));

    writeln!(output, "static INDEX: &[(&str, &[Entry])] = &[")?;
    for (key, entries) in index {
        writeln!(output, "    ({key:?}, &[")?;
        for entry in entries {
            let (lang, class, mark) = (entry.lang, entry.class, entry.mark);
            writeln!(output, "        Entry {{ lang: {lang:?}, class: {class:?}, mark: {mark:?}, words: &[")?;
            for word in entry.words {
                let (written, bare, apart) = (word.written, word.bare, word.apart);
                writeln!(output, "            Word {{ written: {written:?}, bare: {bare:?}, apart: {apart} }},")?;
            }
            writeln!(output, "        ] }},")?;
        }
        writeln!(output, "    ]),")?;
    }
    writeln!(output, "];")?;
    output.flush()
}
