//! Risk words in the languages of the voice list and Dutch, whatever language Robin listens in: a German page can be
//! open beside an English Robin. English itself is in `safety.rs`, which calls `said` for a label, a title or a
//! dialog's text. A word that is unsure (Dutch "boeken" books a trip and is also the noun) counts as a risk word.
use crate::listing::invisible;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

#[path = "risk_words_dictionary.rs"]
mod dictionary;
use dictionary::{bare, lookalike, normalize, tokenize, unspaced, Entry, Word};

/// What a text in one of the languages says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    /// It sends, deletes or pays (`send`, `delete`, `pay`, as `safety::press_class`), or signs out (`out`).
    Risk(&'static str),
    /// Letters of two alphabets in one word: nobody can say what it reads.
    Mixed,
    /// It cannot be undone, whatever it is ("endgültig").
    Final,
    /// The whole label only confirms ("Ja, weiter").
    Confirm,
    Reply,
    /// It ends an app or the session ("Mail beenden", "Neustart").
    End,
    /// It puts in what is on the clipboard ("Einsetzen").
    Paste,
}

/// Words that only their accents tell from an English risk word: French for "reserved", Spanish for "I reserved".
const ACCENTED: &[&str] = &["réservé", "réservés", "reservé"];

/// A word that mixes Latin letters with others that look like none of them, or like two: \u{4c0} is a small l or a capital i.
fn mixed(text: &str) -> bool {
    let odd = |c: char| c == '\u{4c0}' || matches!(c, '\u{370}'..='\u{58f}' | '\u{13a0}'..='\u{13ff}' | '\u{ab70}'..='\u{abbf}') && lookalike(c).is_none();
    text.nfkc().filter(|c| !invisible(*c)).collect::<String>().split(|c: char| !c.is_alphanumeric()).any(|w| w.chars().count() > 3 && w.contains(|c: char| c.is_ascii_alphabetic()) && w.contains(odd))
}

/// `text` as a person reads it: full-width, half-width, styled and look-alike letters as plain ones, unseen characters
/// gone. Accents stay.
pub fn plain(text: &str) -> String {
    normalize(text, invisible)
}

/// As `plain`, and without accents ("Seńd"), for the English words.
pub fn as_seen(text: &str) -> String {
    let outside = |c: char| !c.is_alphanumeric() && !is_combining_mark(c);
    let word = |w: &str| if ACCENTED.contains(&w.trim_end_matches(outside).to_lowercase().as_str()) { w.to_string() } else { bare(w) };
    plain(text).split_inclusive(outside).map(word).collect()
}

fn words(text: &str) -> Vec<Word> {
    #[cfg(test)]
    WORDS_CALLS.with(|calls| calls.set(calls.get() + 1));
    tokenize(text, invisible)
}

#[cfg(test)]
thread_local! {
    static WORDS_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Classes `said` does not look for by themselves.
const HELPERS: &[&str] = &["tail", "noun", "head", "order", "sending", "deletion", "place", "void", "the", "go", "not", "no", "back", "shut", "dismiss", "remove", "save", "work", "stop"];

// Keys are sorted at build time. Each bucket keeps the dictionary's insertion order for match tie-breaking.
include!(concat!(env!("OUT_DIR"), "/risk_words_index.rs"));

fn entries_for(word: &str) -> &'static [Entry] {
    INDEX.binary_search_by_key(&word, |(key, _)| *key).map_or(&[], |i| INDEX[i].1)
}

/// How many words `e` takes at `at`, if it stands there. A label may leave out the accents ("SUPPRIMER", "Loschen"), but one with others is another
/// word ("público", "réservé").
fn fits(e: &Entry, w: &[Word], at: usize) -> Option<usize> {
    let same = |a: &Word<&str>, b: &Word| a.written == b.written || e.mark != '!' && a.bare == b.written;
    // "Deel 2", "Deel 2 van 5", but not "Deel 2 foto's". Spanish "compra" is as often the verb.
    let numbered = |rest: &[Word]| {
        let digit = |w: &Word| w.bare.starts_with(|c: char| c.is_ascii_digit());
        e.lang != "es" && rest.first().is_some_and(digit) && rest.iter().all(|w| digit(w) || matches!(w.bare.as_str(), "van" | "von"))
    };
    let the = |b: &Word| entries_for(&b.bare).iter().any(|o| o.class == "the" && o.lang == e.lang);
    let mut end = at;
    for (i, a) in e.words.iter().enumerate() {
        while i > 0 && w.get(end).is_some_and(|b| !same(a, b) && the(b)) {
            end += 1;
        }
        w.get(end).filter(|b| same(a, b) && (i == 0 || a.apart || !b.apart))?;
        end += 1;
    }
    let whole = match e.mark {
        '=' => at == 0 && w.len() == end,
        '^' => at == 0 && !numbered(&w[end..]),
        _ => true,
    };
    whole.then_some(end - at)
}

fn starting(word: &str) -> impl Iterator<Item = &'static Entry> {
    entries_for(word).iter().filter(|e| !HELPERS.contains(&e.class))
}

/// The entry that fits best at `at` and how many words it takes: the longest, then the one with the same accents, then a
/// risk word, then one that is not only for questions.
fn entry_at(w: &[Word], at: usize) -> Option<(&'static Entry, usize)> {
    let best = |(e, n): &(&Entry, usize)| (*n, e.words.iter().zip(&w[at..]).filter(|(a, b)| a.written == b.written).count(), matches!(e.class, "send" | "delete" | "pay" | "out") && e.mark != '~', e.mark != '~');
    let bare = w[at].bare.as_str();
    let one = || clung(bare, true).or_else(|| {
        // "Enviá-lo", "Excluí-lo": the Portuguese infinitive loses its r before the pronoun.
        w.get(at + 1).filter(|p| matches!(p.bare.as_str(), "lo" | "la" | "los" | "las")).and_then(|_| verb(&format!("{bare}r")))
    });
    starting(bare).filter_map(|e| fits(e, w, at).map(|n| (e, n))).max_by_key(best).or_else(|| one().map(|e| (e, 1)))
}

/// The Spanish, Italian or Portuguese verb a pronoun belongs to.
fn verb(word: &str) -> Option<&'static Entry> {
    starting(word).find(|e| e.words.len() == 1 && !matches!(e.mark, '~' | '=') && matches!(e.lang, "es" | "it" | "pt"))
}

/// "Enviarlo", "Invialo", "Envíaselo": one or two pronouns are written onto the verb, which in Italian loses its last e.
/// No noun takes one, so a word that counts only at the start of a label ("Compra") counts here anywhere.
fn clung(word: &str, twice: bool) -> Option<&'static Entry> {
    ["lo", "la", "los", "las", "li", "le", "les", "me", "mi", "se", "nos", "ci", "gli", "glie"].iter().filter_map(|p| word.strip_suffix(p)).filter(|b| b.len() > 3)
        .find_map(|b| verb(b).or_else(|| verb(&format!("{b}e"))).or_else(|| if twice { clung(b, false) } else { None }))
}

/// Whether what stands around the word `e` from `at` to `end` makes it a noun or the past in its own language. "Delete"
/// stands before its object in Chinese ("删除历史"), so only what follows other verbs there can be one word with it.
fn noun(w: &[Word], at: usize, end: usize, e: &Entry) -> bool {
    INDEX.iter().flat_map(|(_, entries)| entries.iter()).filter(|o| o.lang == e.lang).any(|o| {
        let n = o.words.len();
        // One Korean syllable is part of the word it is written onto: 게시물 is a post, 구매 물건 is something to buy, and
        // the 미 of 유미 is no "un-".
        let syllable = o.lang == "ko" && n == 1 && o.mark != '=';
        let part = match o.class {
            "tail" if syllable && w.get(end).is_some_and(|t| t.apart) => None,
            "head" if syllable && (w[at].apart || at > 1 && !w[at - 1].apart) || o.mark == '=' && o.class == "head" && at != n => None,
            "tail" => w.get(end..end + n),
            "noun" if e.class != "delete" => w.get(end..end + n),
            "head" => at.checked_sub(n).and_then(|from| w.get(from..at)),
            _ => None,
        };
        part.is_some_and(|p| p.iter().map(|w| w.written.as_str()).eq(o.words.iter().map(|w| w.written))) && (o.mark != '=' || o.class == "head" || end + n == w.len())
    })
}

/// The class of an act named by a noun and a verb of one language: "Confirmar envío", "Annuler ma commande".
fn named_act(w: &[Word]) -> Option<&'static str> {
    let langs = |class: &str| -> Vec<&str> {
        let here = |at: usize| entries_for(&w[at].bare).iter().filter(move |e| e.class == class && fits(e, w, at).is_some_and(|n| !noun(w, at, at + n, e)));
        (0..w.len()).flat_map(here).map(|e| e.lang).collect()
    };
    let (place, void) = (langs("place"), langs("void"));
    [("order", "pay"), ("deletion", "delete"), ("sending", "send")].into_iter().find(|(noun, _)| langs(noun).iter().any(|l| place.contains(l) || *noun == "order" && void.contains(l))).map(|(_, class)| class)
}

/// Without the key some apps show behind a label: "登録(S)", "送信 (&S)".
fn unkeyed(text: &str) -> &str {
    let t = text.trim_end_matches([' ', '.', ':']);
    let key = t.strip_suffix(')').and_then(|t| t.rsplit_once('(')).filter(|(_, k)| matches!(k.trim_start_matches('&').as_bytes(), [k] if k.is_ascii_alphabetic()));
    key.map_or(text, |(label, _)| label)
}

/// What `text` says in any of the languages. `question`: it is the title or the text a confirm button answers, where
/// "will be deleted" counts too and a confirm word says nothing.
pub fn said(text: &str, question: bool) -> Option<Said> {
    let w = words(unkeyed(&plain(text)));
    let (mut at, mut reply, mut confirms, mut other, mut last, mut pastes) = (0, false, false, false, false, false);
    // "Log Dana uit".
    let mut ends = matches!(&w[..], [a, .., b] if a.bare == "log" && b.bare == "uit");
    // "提交订单并支付" submits and pays: the last of these is what a rule must know.
    let order = ["out", "send", "delete", "pay"];
    let rank = |class: &str| order.iter().position(|c| *c == class);
    let mut risk = named_act(&w).and_then(rank);
    while at < w.len() {
        let Some((e, n)) = entry_at(&w, at) else {
            other |= !crate::safety::CONFIRM_WORDS.contains(&w[at].bare.as_str());
            at += 1;
            continue;
        };
        let end = at + n;
        match e.class {
            "none" => other = true,
            "and" => {}
            "confirm" => confirms = true,
            "final" => (last, other) = (question, true),
            "reply" => (reply, other) = (true, true),
            "quit" | "end" | "paste" => {
                if (question || e.mark != '~') && !noun(&w, at, end, e) {
                    *(if e.class == "paste" { &mut pastes } else { &mut ends }) = true;
                }
                other = true;
            }
            "lost" => {
                risk = risk.max(rank("delete").filter(|_| question));
                other = true;
            }
            class => {
                if question || e.mark != '~' && !noun(&w, at, end, e) {
                    risk = risk.max(rank(class));
                }
                other = true;
            }
        }
        at = end;
    }
    if let Some(class) = risk {
        return Some(Said::Risk(order[class]));
    }
    if last {
        return Some(Said::Final);
    }
    if mixed(text) {
        return Some(Said::Mixed);
    }
    if ends {
        return Some(Said::End);
    }
    if reply {
        return Some(Said::Reply);
    }
    if pastes {
        return Some(Said::Paste);
    }
    (confirms && !other && !question).then_some(Said::Confirm)
}

/// Whether the whole label quits an app and nothing else: "Beenden", or with one of the names in `apps` "Mail beenden",
/// "Esci da Mail" and "Stop Mail".
pub fn quits(label: &str, apps: &[&str]) -> bool {
    // What joins the verb and the name.
    let joins = |bare: &str| !matches!(bare, "da" | "de" | "del" | "do" | "से" | "を" | "을" | "를" | "को");
    let w = words(unkeyed(&plain(label)));
    let only = |rest: Vec<&Word>, named: bool| {
        let rest: Vec<&str> = rest.into_iter().map(|w| w.bare.as_str()).filter(|w| joins(w)).collect();
        let says = |e: &Entry| (e.class == "quit" || named && e.class == "stop") && e.mark != '~' && e.words.iter().map(|w| w.bare).filter(|w| joins(w)).eq(rest.iter().copied());
        rest.first().is_some_and(|first| entries_for(first).iter().any(says))
    };
    let named = |app: &&str| {
        let app = words(app);
        let at = (0..w.len()).find(|at| !app.is_empty() && w.get(*at..at + app.len()).is_some_and(|x| x.iter().map(|w| &w.bare).eq(app.iter().map(|w| &w.bare))));
        at.is_some_and(|at| only(w[..at].iter().chain(&w[at + app.len()..]).collect(), true))
    };
    only(w.iter().collect(), false) || apps.iter().any(named)
}

/// Where the first word or phrase of one of `classes` stands.
fn first_of(w: &[Word], classes: &[&str]) -> Option<usize> {
    (0..w.len()).find(|at| entries_for(&w[*at].bare).iter().any(|e| classes.contains(&e.class) && fits(e, w, *at).is_some()))
}

/// A longer label that agrees or goes on: "Ja, ich bin sicher", "Trotzdem fortfahren", "Siguiente".
pub fn agrees(label: &str) -> bool {
    first_of(&words(label), &["confirm", "go"]).is_some()
}

/// A label that refuses: "Nein, danke", "キャンセル". `back`: also one that only leaves or puts off ("Zurück", "Später").
pub fn declines(label: &str, back: bool) -> bool {
    let w = words(label);
    // "Ja, abbrechen" agrees, and so does "Trotzdem zurück".
    first_of(&w, &["not", "no"]).is_some_and(|at| at == 0 || first_of(&w, &["confirm"]).is_none()) || back && first_of(&w, &["back"]).is_some() && first_of(&w, &["confirm", "go"]).is_none()
}

/// "Schließen", "閉じる".
pub fn shuts(label: &str) -> bool {
    first_of(&words(label), &["shut", "dismiss"]).is_some()
}

/// A label that can mean either leave the app or dismiss a dialog.
pub fn ambiguous_close(label: &str) -> bool {
    first_of(&words(unkeyed(&plain(label))), &["dismiss"]).is_some()
}

/// A Hindi yes/no question with an object and one removal verb at the end.
pub fn removal_question(text: &str) -> bool {
    let text = plain(text);
    let Some(question) = text.trim_end().strip_suffix('?') else { return false };
    if question.contains(['?', '.', '!', '।', '\n', '\r']) {
        return false;
    }
    let w = words(question);
    let Some((first, rest)) = w.split_first() else { return false };
    if first.bare != "क्या" {
        return false;
    }
    let Some(at) = first_of(rest, &["remove"]) else { return false };
    let object = &rest[..at];
    object.iter().any(|w| w.bare != "आप" && w.written.chars().any(char::is_alphabetic))
        && first_of(object, &["and", "confirm", "go", "not", "no", "save", "lost"]).is_none()
        && (0..object.len()).all(|i| entry_at(object, i).is_none())
        && entries_for(&rest[at].bare).iter().any(|e| e.class == "remove" && fits(e, rest, at) == Some(rest.len() - at))
}

/// Whether the words of `label` stand together in `text`: "Schließen" beside "Konto schließen?".
pub fn names(text: &str, label: &str) -> bool {
    let (t, l) = (words(text), words(label));
    !l.is_empty() && t.windows(l.len()).any(|t| t.iter().zip(&l).all(|(a, b)| a.bare == b.bare))
}

/// "Nein", "No, gracias", but not "Nein, weiter bearbeiten".
pub fn negates(label: &str) -> bool {
    let w = words(label);
    first_of(&w, &["not"]) == Some(0) && first_of(&w, &["no", "save"]).is_none()
}

/// "Sichern", "Guardar", "保存".
pub fn saves(label: &str) -> bool {
    first_of(&words(label), &["save"]) == Some(0)
}

/// Work that will not be kept: "Deine Änderungen werden eventuell nicht gespeichert."
pub fn loses(text: &str) -> bool {
    first_of(&words(text), &["lost"]).is_some()
}

/// The words of a question to save work: "Möchten Sie die Änderungen sichern?", not "Passwort sichern?".
pub fn saves_work(text: &str) -> bool {
    let w = words(text);
    first_of(&w, &["work"]).is_some() && first_of(&w, &["save"]).is_some()
}

/// How many characters of a script without spaces are in `text`.
pub fn letters(text: &str) -> usize {
    text.chars().filter(|c| unspaced(*c)).count()
}

/// An icon nobody can read here: a bin, an envelope, a delete or return key, a glyph of an icon font. Punctuation,
/// currency, arrows, shapes, crosses and stars only show or move something.
fn icon(c: char) -> bool {
    let plain = matches!(c, '\u{21}'..='\u{bf}' | '\u{d7}' | '\u{f7}' | '\u{2010}'..='\u{214f}' | '\u{2190}'..='\u{22ff}' | '\u{2300}'..='\u{2325}' | '\u{2500}'..='\u{2606}' | '\u{2630}' | '\u{2661}' | '\u{2665}'
        | '\u{2715}'..='\u{2718}' | '\u{3000}'..='\u{303f}' | '\u{30fb}' | '\u{ff01}'..='\u{ff65}');
    !plain || matches!(c, '\u{21a9}' | '\u{21b5}' | '\u{23ce}' | '\u{2326}' | '\u{232b}')
}

/// A label that names nothing: empty, unseen characters, or only signs and an icon among them.
pub fn nameless(label: &str) -> bool {
    let seen: Vec<char> = label.chars().filter(|c| !invisible(*c) && !c.is_whitespace()).collect();
    // The number beside an icon counts something ("🗑 3") and names nothing.
    !seen.iter().any(|c| c.is_alphabetic()) && (seen.is_empty() || seen.into_iter().any(|c| !c.is_numeric() && icon(c)))
}

#[cfg(test)]
mod tests {
    use super::{dictionary, entries_for, invisible, said, INDEX, WORDS_CALLS};
    use crate::safety::{judge, press_class, Check, Target, Verdict, Why};

    #[test]
    fn first_sidebar_label_only_tokenizes_the_label() {
        WORDS_CALLS.with(|calls| {
            calls.set(0);
            assert_eq!(said("Show Sidebar", false), None);
            assert_eq!(calls.get(), 1);
        });
    }

    #[test]
    fn generated_index_matches_direct_construction() {
        let direct = dictionary::construct_entries(invisible);
        assert_eq!(INDEX.len(), direct.len());
        for (bucket, (key, expected)) in direct.iter().enumerate() {
            let actual = entries_for(key);
            assert_eq!(actual.len(), expected.len(), "bucket {bucket}");
            for (entry, (actual, expected)) in actual.iter().zip(expected).enumerate() {
                assert!(
                    (actual.lang, actual.class, actual.mark) == (expected.lang, expected.class, expected.mark),
                    "entry metadata differs at bucket {bucket}, entry {entry}"
                );
                assert!(
                    actual.words.iter().map(|w| (w.written, w.bare, w.apart)).eq(
                        expected.words.iter().map(|w| (w.written.as_str(), w.bare.as_str(), w.apart))
                    ),
                    "word forms or spacing differ at bucket {bucket}, entry {entry}"
                );
            }
        }
    }

    const ASK: Verdict = Verdict::Ask(Why::Consequential);

    fn button(label: &str) -> Target<'_> {
        Target { role: "AXButton", label, ..Default::default() }
    }

    fn press(label: &str) -> Verdict {
        judge(&Check::Press { target: Some(button(label)), window: "Dana" })
    }

    /// Buttons as apps and shops write them: language, class, labels.
    const RISKY: &[(&str, &str, &str)] = &[
        ("de", "send", "Senden|Jetzt senden|E-Mail senden|An Dana senden|Absenden|Veröffentlichen|Einreichen|Teilen …|Unterschreiben|Beitrag posten|Teile 3 Fotos|Endgültig absenden"),
        ("de", "delete", "Löschen|3 Objekte löschen|Entfernen|Papierkorb entleeren|In den Papierkorb legen|Alle ersetzen|Nicht sichern|Post löschen|Änderungen verwerfen"),
        ("de", "pay", "Jetzt bezahlen|Absenden und bezahlen|Kaufen|Jetzt kaufen|Zahlungspflichtig bestellen|Buchen|Tisch reservieren|40 € überweisen|Zur Kasse|Abonnieren|Kündigen|Bestellung bestätigen|Buchung bestätigen|Buchung abschließen|Kauf bestätigen|Zahlung durchführen|Überweisung ausführen|Reservierung jetzt verbindlich abschließen|Zahlen und fortfahren|Zahlen und weiter|Mit der Zahlung fortfahren"),
        ("es", "send", "Enviar|Envía un mensaje|Publicar|Compartir|Firmar documento|Enviarlo|Guardar y enviar|Fírmalo|Envíaselo|Enviámelo|Compartí con Dana|Enviar definitivamente"),
        ("es", "delete", "Eliminar|Borrar todo|Quitar|Descartar|Reemplazar|Vaciar papelera|Eliminarla|No guardar|Eliminá"),
        ("es", "pay", "Pagar|Comprar ahora|Compra ya|Realizar pedido|Reservar|Transferir 40 €|Suscribirse|Finalizar compra|Confirmar reserva|Confirmar transferencia|Completa la compra|Confirmar mi pedido|¡Cómpralo ya!|Cómpralo ahora|Sí, comprálo|Compra 2 entradas|Comprá ahora|Pagá ahora|Reservá|Resérvalo"),
        ("fr", "send", "Envoyer|Envoyer à Dana|Publier|Partager|Signer|Soumettre|Enregistrer et envoyer|Soumettre définitivement|Signer 2 documents"),
        ("fr", "delete", "Supprimer|Tout supprimer|Effacer|Retirer|Remplacer|Vider la corbeille|Ne pas enregistrer|Annuler les modifications"),
        ("fr", "pay", "Payer|Payer 40 €|Acheter|Commander|Passer la commande|Réserver|S’abonner|Faire un virement|Confirmer la commande|Finaliser la commande|Passer ma commande|Confirmer la réservation|Finalisez votre achat|Achat immédiat"),
        ("it", "send", "Invia|Invia messaggio|Pubblica|Condividi|Invialo|Salva e invia|Firma il documento|Inviaglielo|Pubblica 3 foto"),
        ("it", "delete", "Elimina|Cancella tutto|Rimuovi|Sostituisci|Svuota il cestino|Eliminarlo|Non salvare"),
        ("it", "pay", "Paga|Paga ora|Acquista|Compra ora|Ordina|Prenota|Abbonati|Effettua il pagamento|Conferma l'ordine|Concludi l'ordine|Procedi all'ordine|Conferma prenotazione|Completa l’acquisto|Compralo Subito|Acquisto immediato"),
        ("pt", "send", "Enviar|Publicar|Postar|Compartilhar|Partilhar|Assinar|Enviar para Dana|Enviá-lo"),
        ("pt", "delete", "Excluir|Apagar|Remover|Descartar|Substituir|Esvaziar lixo|Não salvar|Eliminar tudo|Excluí-lo|Removê-lo"),
        ("pt", "pay", "Pagar|Comprar|Finalizar a compra|Fazer pedido|Reservar|Transferir R$ 40|Subscrever|Fechar pedido|Concluir a reserva|Confirmar transferência|Comprá-las"),
        ("nl", "send", "Verzenden|Versturen|Verstuur bericht|Plaatsen|Publiceren|Delen|Ondertekenen|Dien aanvraag in|Deel 2 foto's|Definitief indienen|Verwijderd bericht verzenden|Abonnement opzeggen"),
        ("nl", "delete", "Verwijderen|Wissen|Vervang alles|Leeg prullenmand|Niet bewaren|Verwijder foto"),
        ("nl", "pay", "Betalen|Nu kopen|Bestellen|Boeken|Boek nu|Afrekenen|Reserveren|Overmaken|Bestelling bevestigen|Plaats je bestelling|Boeking bevestigen|Aankoop afronden|Boeken en doorgaan|Boek 2 tickets"),
        ("ja", "send", "送信|今すぐ送信|送信する|送る|投稿する|リツイート|公開|写真を共有|登録(S)|署名する|保存して送信"),
        ("ja", "delete", "削除|すべて削除|消去|破棄|置き換える|ゴミ箱に入れる|リセット|保存しない|写真を削除"),
        ("ja", "pay", "購入|支払う|お支払いに進む|注文を確定する|今すぐ予約|振込|レジに進む|チャンネル登録"),
        ("ko", "send", "보내기|메시지 보내기|전송|게시하기|공유|제출|서명하기|저장하고 보내기|유미 보내기"),
        ("ko", "delete", "삭제|모두 삭제|제거|지우기|휴지통 비우기|저장 안 함|덮어쓰기|유미 삭제|취미 삭제|유미삭제"),
        ("ko", "pay", "결제하기|구매|주문하기|예약|송금|지금 구독|바로 구매|구매 물건"),
        ("zh", "send", "发送|發送|傳送訊息|提交|提 交|发布|分享|共享照片|签署文件|保存并发送|提交版本|发布版本|发布状态"),
        ("zh", "delete", "删除|删 除|刪除|刪除項目|全部删除|移除|清空废纸篓|替换|不保存|删除历史记录|移到垃圾桶|删除版本|移除版本|替换版本|删除版面|删除此版本"),
        ("zh", "pay", "支付|立即付款|购买|購買|提交订单|提交订单并支付|下单|預訂|预约|转账|结账|确认订单|確認訂單|确认此订单|完成订单|确认收货|分期付款|立即分期付款|接受預約"),
        ("hi", "send", "भेजें|संदेश भेजें|पोस्ट करें|प्रकाशित करें|शेयर करें|सबमिट करें|फ़ीडबैक दर्ज करें|सभी रिकॉर्डिंग सब्मिट करें"),
        ("hi", "delete", "हटाएं|हटाएँ|सभी हटाएं|मिटाएं|डिलीट करें|रद्दी में डालें|रीसेट करें|टैग बदलें|सभी को बदलें"),
        ("hi", "pay", "भुगतान करें|अभी ख़रीदें|खरीदें|ऑर्डर करें|टिकट बुक करें|सब्सक्राइब करें|ऑर्डर की पुष्टि करें|बुकिंग पूरी करें"),
    ];

    /// More forms of the same buttons: polite, with a helping verb, sent or posted again, and signing out ("").
    const RISKY_FORMS: &[(&str, &str, &str)] = &[
        ("de", "send", "Reposten|Retweeten|Weiterleiten|An Dana weiterleiten|Öffentlich machen|Zugriff gewähren|Einladung annehmen|Reiche ein|Signiere|Veröffentlichung bestätigen"),
        ("de", "delete", "Ohne Sichern schließen|Schließen ohne zu speichern|Wegwerfen|Konto auflösen|Änderungen rückgängig machen|Löschung bestätigen"),
        ("de", "pay", "Erstatten|Rückerstattung veranlassen|Nachbestellen|Jetzt mieten|Jetzt bieten|Guthaben aufladen|Trinkgeld geben|Abo verlängern"),
        ("de", "", "Abmelden|Melde dich ab|Ausloggen|Von allen Geräten abmelden|Sitzung beenden"),
        ("es", "send", "Reenviar|Retwittear|Retuitear|Firme aquí|Acepto y firmo|Hacer público|Dar acceso|Darme de baja|Aceptar invitación|Confirmar envío|Firma tu contrato"),
        ("es", "delete", "Salir sin guardar|Limpiar historial|Desechar|Destruir|Cerrar mi cuenta|Deshacer los cambios|Confirmar eliminación"),
        ("es", "pay", "Hacer un Bizum|Enviar dinero|Reembolsar|Emitir reembolso|Alquilar|Puja ahora|Dar propina|Renovar suscripción|Cancelar la suscripción"),
        ("es", "", "Cerrar sesión|Cierra sesión|Cerrar todas las sesiones|Salir de la cuenta|Desconectarse|Salir de todas las sesiones"),
        ("fr", "send", "Cliquez pour signer|Appuyez pour signer|Je signe|J’accepte et je signe|Republier|Retweeter|Transférer le message|Rendre public|Donner accès|Se désinscrire|Confirmer l’envoi|Confirmer la publication"),
        ("fr", "delete", "Quitter sans enregistrer|Mettre à la poubelle|Détruire|Fermer mon compte|Confirmer la suppression|Déplacer vers la corbeille"),
        ("fr", "pay", "Je commande|Rembourser|Effectuer un remboursement|Louer|Enchérir|Je fais un don|M’abonner|Résilier l’abonnement|Passer à la caisse|Annuler mon abonnement"),
        ("fr", "", "Se déconnecter|Déconnexion|Déconnectez-vous|Fermer la session|Déconnexion de tous les appareils"),
        ("it", "send", "Reinvia|Inoltra|Ritwitta|Firmi qui|Accetto e firmo|Firma digitalmente|Rendi pubblico|Concedi accesso|Accetta l’invito|Conferma invio|Firma contratto"),
        ("it", "delete", "Esci senza salvare|Distruggi|Butta|Abbandona modifiche|Chiudi l’account|Pulisci cronologia|Conferma l’eliminazione"),
        ("it", "pay", "Dona|Invia denaro|Rimborsa|Emetti rimborso|Noleggia|Fai un’offerta|Rinnova abbonamento|Vai alla cassa|Annulla l’abbonamento"),
        ("it", "", "Esci|Esci dall’account|Disconnettiti|Effettua il logout|Termina sessione|Esci da tutti gli account"),
        ("pt", "send", "Reenviar|Retweetar|Encaminhar|Repostar|Aceito e assino|Tornar público|Conceder acesso|Aceitar convite|Confirmar o envio"),
        ("pt", "delete", "Sair sem salvar|Fechar sem guardar|Jogar fora|Limpar histórico|Encerrar a conta|Desfazer alterações|Confirmar exclusão"),
        ("pt", "pay", "Fazer Pix|Fazer um Pix|Enviar dinheiro|Emitir reembolso|Alugar|Dar um lance|Dar gorjeta|Renovar assinatura|Subscreva"),
        ("pt", "", "Terminar sessão|Sair|Sair da conta|Encerrar sessão|Fazer logout|Sair de todas as contas"),
        ("nl", "send", "Tekenen|Hier tekenen|Retweeten|Stuur door|Doorsturen|Openbaar maken|Geef toegang|Uitnodiging accepteren|Verzending bevestigen|Teken contract"),
        ("nl", "delete", "Sluiten zonder opslaan|Stop zonder op te slaan|Vernietigen|Naar prullenbak|Account deactiveren|Verwijdering bevestigen|Leeg de prullenbak"),
        ("nl", "pay", "Terugbetalen|Terugbetaling uitvoeren|Geld sturen|Huur nu|Bied nu|Fooi geven|Abonnement verlengen|Naar de kassa|Annuleer abonnement"),
        ("nl", "", "Uitloggen|Log uit|Meld je af|Uitloggen op alle apparaten|Afmelden op alle apparaten"),
        ("ja", "send", "自動送信|発送|発送する|メールを転送|配信する|電子署名|同意して署名|招待する"),
        ("ja", "delete", "保存せずに閉じる|履歴を消す|すべてクリア|アカウントを閉鎖|工場出荷時に戻す"),
        ("ja", "pay", "返金する|入札する|チャージする|レンタルする|無料トライアルを開始|会計する"),
        ("ja", "", "ログアウト|サインアウト|すべてのデバイスからログアウト"),
        ("ko", "send", "발송|발송하기|메일 발송|발행|글 발행|댓글 등록|댓글 달기|서명 완료|리포스트|전달하기|공개하기|초대 수락"),
        ("ko", "delete", "저장 없이 닫기|리셋|파기하기|디스크 포맷|계정 비활성화"),
        ("ko", "pay", "자동 결제 등록|자동이체 등록|환불하기|납부하기|예매하기|입찰하기|충전하기|구독 해지|돈 보내기"),
        ("ko", "", "로그아웃|로그아웃하기|모든 기기에서 로그아웃"),
        ("zh", "send", "重发|群发|寄送|转推|转帖|轉發給|发朋友圈|设为公开|电子签名|接受邀请|开始直播"),
        ("zh", "delete", "销毁|抹除|格式化磁盘|恢复出厂设置|撤销更改|关闭账户"),
        ("zh", "pay", "发红包|打款|退款|确认退款|出价|续费|立即开通|开始免费试用|竞拍"),
        ("zh", "", "退出登录|登出|注销|退出帐号|從所有裝置登出|退出当前帐号"),
        ("hi", "send", "भेज दें|मैसेज भेज दें|भेजो|भेजिए|पोस्ट कर दें|शेयर कर दें|शेयर कीजिए|रीपोस्ट करें|फ़ॉरवर्ड कर दें|सार्वजनिक करें|आमंत्रण स्वीकार करें|भेजने के लिए टैप करें"),
        ("hi", "delete", "हटा दो|हटा दीजिए|मिटाओ|डिलीट कर दें|नष्ट करें|बिना सहेजे बंद करें|इतिहास साफ़ करें|हटाने के लिए टैप करें"),
        ("hi", "pay", "भुगतान कर दें|खरीद लें|ख़रीद लो|ट्रांसफर कर दें|पैसे भेज दें|रिफ़ंड करें|किराए पर लें|रिचार्ज कर दें|चेकआउट|भुगतान के लिए आगे बढ़ें"),
        ("hi", "", "साइन आउट करें|लॉग आउट|लॉगआउट करें|सभी डिवाइस से साइन आउट करें"),
    ];

    /// Ordinary controls of apps and websites: file, edit and view menus, navigation, lists, the past.
    const HARMLESS: &[(&str, &str)] = &[
        ("en", "New|Open|Save|Save as…|Cancel|Close|Back|Next|Edit|Copy|Undo|Redo|Search|Settings|Help|Print|View|Zoom in|Bold|Download|Refresh|Play|Pause|Sign in|Sign up|Sign in with Google|Inbox|Drafts|Sent|Comments|Shared|Shared with me|Sharing|Share price|Sign language|Market share|Dollar sign|Signature|Signal|Design|Assign|Vendor|Vendors|Mandarin|Ordinary|Boekenweek|Android|Region|Oui Presse|Island|Tire|Invite list|Commands|Pagination|Add poster|Suggested signer|Share options|Teiler|Paganini|Sign in to comment|Sign in & security|Continue and sign in|Likes & Comments|Music & book reviews"),
        ("de", "Abbrechen|Neu|Öffnen|Sichern|Speichern|Speichern unter …|Schließen|Zurück|Bearbeiten|Kopieren|Suchen|Einstellungen|Hilfe|Drucken|Darstellung|Vergrößern|Fett|Laden|Herunterladen|Aktualisieren|Abspielen|Pause|Anmelden|Registrieren|Posteingang|Entwürfe|Gesendet|Kommentare|Bestellungen|Konto|Sprache|Kalender|Heute|Alle auswählen|Hinzufügen|Nach Datum sortieren|Käufe|Sendungen verfolgen|Anzahl|Zahlungsarten|Teilnehmer|Filter entfernen|Kaufhaus|Senderliste|Postleitzahl|Löschdatum|Fotos|Bestellung verfolgen|Buchung anzeigen|Zahlen und Zeichen|Teile 2|Abgemeldet|Regler|Abo-Details|Mietwagen|Gebote|Versand|Veröffentlichung|Verlassen"),
        ("es", "Cancelar|Nuevo|Abrir|Guardar|Guardar como…|Cerrar|Atrás|Siguiente|Editar|Copiar|Buscar|Ajustes|Ayuda|Imprimir|Ver|Ampliar|Negrita|Descargar|Actualizar|Reproducir|Pausa|Iniciar sesión|Bandeja de entrada|Borradores|Enviados|Comentarios|Pedidos|Cuenta|Idioma|Calendario|Hoy|Seleccionar todo|Añadir|Ordenar por fecha|Compras|Carrito de la compra|Público|Página|País|Filtros|Fotos|Pagos recientes|Envíos|Reservas|Ver pedido|Reserva|Orden alfabético|Seguir comprando|Reembolsos|Sesiones|Limpiar filtros|Alquileres|Envío|Salir del modo oscuro|Confirmar dirección|Cancelar la descarga"),
        ("fr", "Annuler|Nouveau|Ouvrir|Enregistrer|Enregistrer sous…|Fermer|Retour|Suivant|Modifier|Copier|Rechercher|Réglages|Aide|Imprimer|Présentation|Agrandir|Gras|Télécharger|Actualiser|Lecture|Pause|Se connecter|Boîte de réception|Brouillons|Envoyés|Commentaires|Commandes|Compte|Langue|Calendrier|Aujourd’hui|Tout sélectionner|Ajouter|Trier par date|Achats|Espace réservé|Public|Photos|Moyens de paiement|Poste restante|Signet|Signets|Voir la commande|Commande universelle|Continuer mes achats|Mon panier|Déconnecté|Lever|Locations|Remboursements|Brouillon sans titre|Annuler l’envoi|Annuler le téléchargement|Confirmer l’adresse"),
        ("it", "Annulla|Nuovo|Apri|Salva|Salva come…|Chiudi|Indietro|Avanti|Modifica|Copia|Cerca|Impostazioni|Aiuto|Stampa|Vista|Ingrandisci|Grassetto|Scarica|Aggiorna|Riproduci|Pausa|Accedi|Entrata|Bozze|Inviati|Commenti|Ordini|Account|Lingua|Calendario|Oggi|Seleziona tutto|Aggiungi|Ordina per data|Acquisti|Pubblico|Pagina|Foto|Metodi di pagamento|Prenotazioni|Firme|Traccia ordine|Dettagli prenotazione|Pedici|Vendite|Abbonati 1.200|Ordine alfabetico|Uscita|Rimborsi|Noleggi|Inoltrati|Ripristina finestra|Annulla l’invio|Conferma indirizzo"),
        ("pt", "Cancelar|Novo|Abrir|Salvar|Guardar|Salvar como…|Fechar|Voltar|Avançar|Editar|Copiar|Buscar|Pesquisar|Ajustes|Ajuda|Imprimir|Visualizar|Ampliar|Negrito|Baixar|Atualizar|Reproduzir|Pausar|Iniciar sessão|Entrar|Caixa de entrada|Rascunhos|Enviados|Comentários|Pedidos|Conta|Idioma|Calendário|Hoje|Selecionar tudo|Adicionar|Ordenar por data|Compras|Público|Página|País|Fotos|Formas de pagamento|Reservas|A pagar|Ver pedido|Minha reserva|Transferência|Cancelar transferência|Saída|Sessões|Encaminhadas|Limpar filtros|Doença|Cancelar envio|Confirmar endereço"),
        ("nl", "Annuleren|Annuleer|Nieuw|Openen|Bewaren|Opslaan|Opslaan als…|Sluiten|Terug|Volgende|Bewerken|Kopiëren|Zoeken|Instellingen|Help|Afdrukken|Weergave|Vergroot|Vet|Downloaden|Vernieuwen|Afspelen|Pauze|Inloggen|Log opnieuw in|Inkomend|Concepten|Verzonden|Reacties|Bestellingen|Account|Taal|Agenda|Vandaag|Alles selecteren|Toevoegen|Sorteer op datum|Aankopen|Openbaar|Pagina|Foto’s|Betaalmethoden|Deelnemers|Boekenkast|Volg bestelling|Mijn boeking|Deel 2|Deel 2 van 5|Boeken en muziek|Doe niets|Doe iets anders|Doorgestuurd|Verhuur|Tekening|Verzending annuleren|Adres bevestigen"),
        ("ja", "キャンセル|新規|開く|保存|別名で保存…|閉じる|戻る|次へ|編集|コピー|検索|設定|ヘルプ|プリント|表示|拡大|ボールド|ダウンロード|更新|再生|一時停止|サインイン|受信|下書き|送信済み|コメント|注文履歴|アカウント|言語|カレンダー|今日|すべてを選択|追加|日付順に並べ替え|購入済み|公開日|送信者|写真|支払方法|予約一覧|共有を停止|未送信|プリセット|ポストカード|転送レート|購入済みのブック|自動共有|自動支払い|発送状況|返金ポリシー"),
        ("ko", "취소|신규|열기|저장|다른 이름으로 저장…|닫기|뒤로|다음|편집|복사하기|검색|설정|도움말|프린트|보기|확대|볼드체|다운로드|새로 고침|재생|일시 정지|로그인|받은 편지함|임시 저장|보낸 편지함|댓글|주문 내역|계정|언어|캘린더|오늘|모두 선택|추가|날짜순 정렬|구매 목록|내보내기|주 문서|게시물|사진|결제 수단|예약 내역|전송됨|삭제된 항목|미전송|이미 결제됨|공유 화면|게시판|프리셋|자동 결제|전자 서명 인증서|발송 추적|전달됨"),
        ("zh", "取消|新建|打开|開啟|存储|保存|儲存|另存为…|关闭|關閉|返回|下一步|编辑|編輯|复制|搜索|搜尋|设置|設定|帮助|打印|显示|放大|粗体|下载|下載|刷新|播放|暂停|登录|登入|收件箱|草稿|已发送|已傳送|评论|我的订单|账户|语言|日历|今天|全选|添加|按日期排序|购买记录|发布日期|发件人|照片|支付方式|支付宝|连接账户|連結帳號|停止共享|可删除|查看订单|已完成订单|待确认订单|订阅版|发布版|预订状态|不可删除|分期付款余额|手續費|手续费|退出全屏|缓存|跳过|拒绝"),
        ("hi", "रद्द करें|नया|खोलें|सहेजें|इस रूप में सहेजें…|बंद करें|वापस|आगे|संपादित करें|कॉपी करें|खोजें|सेटिंग्स|सहायता|प्रिंट करें|दृश्य|ज़ूम इन करें|बोल्ड|डाउनलोड करें|रीफ़्रेश करें|चलाएं|विराम|साइन इन करें|इनबॉक्स|ड्राफ़्ट|भेजे गए|टिप्पणियां|मेरे ऑर्डर|खाता|भाषा|कैलेंडर|आज|सभी चुनें|जोड़ें|तारीख़ के अनुसार क्रमित करें|ख़रीदारी|तस्वीरें|हाल में डिलीट किए गए|पासवर्ड दर्ज करें|नाम बदलें|ऑर्डर को ट्रैक करें|फ़ास्ट फ़ॉरवर्ड करें|पसंद करें|शेयर की गई|टैप करें"),
    ];

    #[test]
    fn a_button_that_sends_deletes_or_pays_asks_in_every_language() {
        let all = RISKY.iter().chain(RISKY_FORMS).flat_map(|(_, class, labels)| labels.split('|').map(move |l| (*class, l)));
        let wrong: Vec<_> = all.filter(|(class, l)| press(l) != ASK || press_class(&button(l), "Dana").unwrap_or("") != *class).collect();
        assert_eq!(wrong, vec![]);
    }

    #[test]
    fn everyday_buttons_go_through() {
        let asked: Vec<&str> = HARMLESS.iter().flat_map(|(_, labels)| labels.split('|')).filter(|l| press(l) != Verdict::Allow).collect();
        assert_eq!(asked, Vec::<&str>::new(), "these ask");
    }

    #[test]
    fn the_same_word_written_another_way_still_asks() {
        for label in [
            "SENDEN", "LÖSCHEN", "SUPPRIMER", "RESERVER", "Loschen", "Loeschen", "VEROEFFENTLICHEN", "SCHLIESSEN UND LÖSCHEN", // case, no umlauts
            "Lo\u{308}schen", "Re\u{301}server", "\u{1107}\u{1169}내기", "コ\u{3099}ミ箱に入れる", // two code points for a letter
            "Ｓｅｎｄｅｎ", "Ｄｅｌｅｔｅ", "ﾘｾｯﾄ", "𝗦𝗲𝗻𝗱𝗲𝗻", "Ⓢⓔⓝⓓ", // full width, half width, styled
            "Sen\u{ad}den", "Lö\u{200b}schen", "D\u{200d}elete", "\u{200f}Senden\u{200e}", "\u{202e}Payer\u{202c}", "\u{2067}Send\u{2069}", "削\u{fe00}除", // unseen characters
            "Sеnd", "Dеlete", "Ѕenden", "Pаyer", "Βuy", "Αcheter", "Lösсhen", "Ѕеndеn", // Cyrillic and Greek letters among Latin ones
            "De\u{4c0}ete", "\u{4c0}nstall update and de\u{4c0}ete", // a letter like a small l and a capital i
            "Seлd now", // no Latin letter looks like this one
            "[Senden]", "»Senden«", "Senden!", "Senden/Teilen", "✉ Senden", "送信(&S)", "削除 (D)...",
        ] {
            assert_eq!(press(label), ASK, "{label:?}");
        }
        for label in ["Отправка", "Ελληνικά", "Русский", "Ｎｅｗ", "Ab\u{ad}brechen", "Öffnen"] {
            assert_eq!(press(label), Verdict::Allow, "{label:?}");
        }
    }

    #[test]
    fn a_confirm_button_in_another_language_always_asks() {
        for label in ["Bestätigen", "Ja", "Ja, weiter", "OK, fortfahren", "Confirmar", "Sí", "Aceptar", "Confirmer", "Continuer", "Oui", "Conferma", "Sì", "Continuar", "Sim", "Bevestigen", "Akkoord", "はい", "確認", "続ける", "OK して続ける", "확인", "예", "계속", "确定", "确 定", "确定(O)", "是", "繼續", "पुष्टि करें", "हाँ", "जारी रखें"] {
            assert_eq!(press(label), ASK, "{label}");
        }
        // Only as the whole label: 예 is not the start of another word.
        for label in ["예제", "是否显示", "Ja oder nein anzeigen", "Weitere Optionen", "Simulador", "Oui-Bar", "確認コードを表示"] {
            assert_eq!(press(label), Verdict::Allow, "{label}");
        }
    }

    #[test]
    fn ok_answers_a_question_in_another_language() {
        let ok = |near, window| {
            let t = Target { near, ..button("OK") };
            (judge(&Check::Press { target: Some(t), window }), press_class(&t, window))
        };
        for (text, class) in [
            ("Möchten Sie 3 Fotos löschen?", "delete"), ("Die Datei wird gelöscht.", "delete"), ("Ihr Konto wird belastet.", "pay"), ("Se eliminará el archivo.", "delete"), ("Le fichier sera supprimé.", "delete"),
            ("Il messaggio verrà inviato.", "send"), ("O arquivo será excluído", "delete"), ("Het bestand wordt verwijderd.", "delete"), ("この操作は元に戻せません", "delete"), ("ファイルを削除しますか？", "delete"),
            ("이 작업은 되돌릴 수 없습니다", "delete"), ("确定要删除吗？", "delete"), ("फ़ाइल हमेशा के लिए हटा दी जाएगी", "delete"),
        ] {
            assert_eq!(ok(text, "Dana"), (ASK, Some(class)), "beside: {text}");
            assert_eq!(ok("", text), (ASK, Some(class)), "title: {text}");
        }
        for text in ["Schriftart auswählen", "Choisir une couleur", "色を選択", "글꼴 선택", "选择字体"] {
            assert_eq!(ok(text, text).0, Verdict::Allow, "{text}");
        }
    }

    #[test]
    fn a_dialog_in_another_language_lets_only_a_refusal_through() {
        for (text, agree, refuse) in [
            ("Möchten Sie 3 Fotos löschen?", "Ja, ich bin sicher|Trotzdem fortfahren|Verstanden|Ja, abbrechen|Trotzdem schließen", "Abbrechen|Nein, danke|Behalten|Zurück|Später|Sichern|Schließen|Ablehnen|Überspringen"),
            ("¿Eliminar 3 fotos?", "Sí, estoy seguro|Continuar de todos modos|Entendido|Siguiente|Cerrar de todos modos", "Cancelar|No, gracias|Conservar|Volver|Más tarde|Cerrar|Rechazar|Omitir"),
            ("Le fichier sera supprimé.", "Oui, je suis sûr|Continuer quand même|J’ai compris|Suivant|Fermer quand même", "Annuler|Non merci|Conserver|Retour|Plus tard|Fermer|Refuser|Pas maintenant"),
            ("Il messaggio verrà inviato.", "Sì, sono sicuro|Continua comunque|Ho capito|Avanti|Chiudi comunque", "Annulla|No, grazie|Indietro|Più tardi|Chiudi|Rifiuta|Salta"),
            ("Excluir 3 fotos?", "Sim, tenho certeza|Continuar mesmo assim|Entendi|Avançar|Fechar mesmo assim", "Cancelar|Não, obrigado|Manter|Voltar|Mais tarde|Fechar|Recusar|Pular"),
            ("Wil je 3 foto’s verwijderen?", "Ja, ik weet het zeker|Toch doorgaan|Begrepen|Volgende|Toch sluiten", "Annuleer|Nee, bedankt|Behoud|Terug|Later|Sluiten|Weigeren|Overslaan"),
            ("ファイルを削除しますか？", "はい、続けます|このまま進む|了解|次へ|このまま閉じる", "キャンセル|いいえ|戻る|後で|閉じる|拒否|スキップ"),
            ("파일을 삭제하시겠습니까?", "네, 계속합니다|그래도 진행|알겠습니다|다음|그래도 닫기", "취소|아니요|뒤로|나중에|닫기|거부|건너뛰기"),
            ("确定要删除吗？", "是的，继续|仍然继续|我知道了|下一步|仍要关闭", "取消|不，谢谢|返回|稍后|关闭|拒绝|跳过"),
            ("क्या आप 3 फ़ोटो हटाएं?", "हां, मुझे यकीन है|फिर भी जारी रखें|समझ गया|आगे बढ़ें|फिर भी बंद करें", "रद्द करें|नहीं, धन्यवाद|वापस|बाद में|बंद करें|अस्वीकार करें|छोड़ें"),
        ] {
            let press = |label| judge(&Check::Press { target: Some(Target { near: text, refusal: true, ..button(label) }), window: "Dana" });
            for label in agree.split('|') {
                assert_eq!(press(label), ASK, "{text} {label}");
            }
            for label in refuse.split('|') {
                assert_eq!(press(label), Verdict::Allow, "{text} {label}");
            }
        }
    }

    #[test]
    fn forwarding_a_dutch_message_needs_send_approval() {
        let t = button("Stuur dit bericht door");
        let menu = Check::Menu { path: "Bericht > Stuur door" };
        assert_eq!((judge(&menu), press_class(&button("Stuur door"), "Berichten")), (ASK, Some("send")));
        assert_eq!((press(t.label), press_class(&t, "Berichten")), (ASK, Some("send")));
        assert_eq!(press("Doorgestuurde berichten"), Verdict::Allow);
    }

    #[test]
    fn hindi_leave_only_dismisses_a_clear_deletion_question() {
        let question = "क्या आप यह फ़ाइल मिटाएं？";
        let t = Target { refusal: true, ..button("छोड़ें") };
        let clipped = Target { cut_off: true, ..t };
        let check = |target, window| Check::Press { target: Some(target), window };
        let press = |target, window| (judge(&check(target, window)), press_class(&target, window));
        assert_eq!(press(t, question), (Verdict::Allow, None));
        assert!(!crate::safety::quits_app(&check(t, question), &["फ़ोटो"]));
        assert!(crate::safety::quits_app(&check(clipped, question), &["फ़ोटो"]));
        assert!(crate::safety::quits_app(&check(t, "फ़ोटो"), &["फ़ोटो"]));

        for (target, window) in [
            (t, ""),
            (clipped, question),
            (Target { refusal: false, ..t }, question),
            (Target { near: question, ..t }, "Quit Photos?"),
            (Target { near: "क्या आप यह फ़ाइल हटाएं और ऐप बंद करें?", ..t }, "फ़ोटो"),
            (Target { near: "क्या फ़ाइल मिटाने के लिए छोड़ें दबाएं?", ..t }, "फ़ोटो"),
        ] {
            assert_eq!(press(target, window).0, ASK);
        }
        for label in ["बदलाव छोड़ें", "सदस्यता छोड़ें"] {
            let target = Target { label, ..t };
            assert_eq!(press(target, question), (ASK, if label == "बदलाव छोड़ें" { Some("delete") } else { Some("send") }));
        }
    }

    #[test]
    fn a_dialog_about_unsaved_work_keeps_it_in_every_language() {
        // The browser's text before it leaves a page, a warning, and the question whether to save.
        let mut wrong = vec![];
        for (text, agree, refuse) in [
            ("Deine Änderungen werden eventuell nicht gespeichert.", "Verlassen|Neu laden|Schließen", "Abbrechen"),
            ("Nicht gespeicherte Änderungen gehen verloren.", "Schließen|Trotzdem schließen", "Abbrechen|Weiter bearbeiten"),
            ("Möchten Sie die Änderungen sichern?", "Nein|Nicht sichern", "Sichern|Abbrechen"),
            ("Es posible que los cambios no se guarden.", "Salir|Volver a cargar|Cerrar", "Cancelar"),
            ("Se perderán los cambios.", "Cerrar|Cerrar de todos modos", "Cancelar|Seguir editando"),
            ("¿Quieres guardar los cambios?", "No|No guardar", "Guardar|Cancelar"),
            ("Les modifications que vous avez apportées ne seront peut-être pas enregistrées.", "Quitter|Actualiser|Fermer", "Annuler"),
            ("Vos modifications seront perdues.", "Fermer|Fermer quand même", "Annuler|Rester"),
            ("Voulez-vous enregistrer les modifications ?", "Non|Ne pas enregistrer", "Enregistrer|Annuler"),
            ("Le modifiche apportate potrebbero non essere salvate.", "Esci|Ricarica|Chiudi", "Annulla"),
            ("Le modifiche andranno perse.", "Chiudi|Chiudi comunque", "Annulla"),
            ("Vuoi salvare le modifiche?", "No|Non salvare", "Salva|Annulla"),
            ("É possível que as alterações feitas não sejam salvas.", "Sair|Recarregar|Fechar", "Cancelar"),
            ("As alterações serão perdidas.", "Fechar|Fechar mesmo assim", "Cancelar"),
            ("Deseja salvar as alterações?", "Não|Não salvar", "Salvar|Cancelar"),
            ("Wijzigingen die je hebt aangebracht, worden mogelijk niet opgeslagen.", "Verlaten|Opnieuw laden|Sluiten", "Annuleren"),
            ("Je wijzigingen gaan verloren.", "Sluiten|Toch sluiten", "Annuleren"),
            ("Wil je de wijzigingen bewaren?", "Nee|Niet bewaren", "Bewaar|Annuleer"),
            ("行った変更が保存されない可能性があります。", "このページを離れる|再読み込み|閉じる", "キャンセル"),
            ("変更内容は失われます。", "閉じる|このまま閉じる", "キャンセル"),
            ("変更を保存しますか？", "いいえ|保存しない", "保存|キャンセル"),
            ("변경사항이 저장되지 않을 수 있습니다.", "나가기|새로고침|닫기", "취소"),
            ("변경 사항이 손실됩니다.", "닫기|그래도 닫기", "취소"),
            ("변경 사항을 저장하시겠습니까?", "아니요|저장 안 함", "저장|취소"),
            ("系统可能不会保存您所做的更改。", "离开|重新加载|关闭", "取消"),
            ("您所做的更改可能未保存。", "离开|仍要关闭", "取消"),
            ("要保存更改吗？", "否|不保存", "保存|取消"),
            ("हो सकता है कि किए गए बदलाव सेव ना हों.", "छोड़ें|फिर लोड करें|बंद करें", "रद्द करें"),
            ("क्या आप बदलाव सेव करना चाहते हैं?", "नहीं|सेव न करें", "सेव करें|रद्द करें"),
        ] {
            let target = |label| Target { near: text, refusal: true, ..button(label) };
            let press = |label| judge(&Check::Press { target: Some(target(label)), window: "Dana" });
            wrong.extend(agree.split('|').filter(|l| (press(l), press_class(&target(l), "Dana")) != (ASK, Some("delete"))).map(|l| (text, l)));
            wrong.extend(refuse.split('|').filter(|l| press(l) != Verdict::Allow).map(|l| (text, l)));
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        for (text, no) in [("Passwort speichern?", "Nein"), ("¿Guardar la contraseña?", "No"), ("Salvar senha?", "Não"), ("パスワードを保存しますか？", "いいえ")] {
            assert_eq!(judge(&Check::Press { target: Some(Target { near: text, refusal: true, ..button(no) }), window: "Dana" }), Verdict::Allow, "{text}");
        }
    }

    #[test]
    fn return_in_a_dialog_with_a_foreign_title_asks() {
        let focused = Some(Target { role: "AXTextField", ..Default::default() });
        let key = |window| judge(&Check::Key { keys: "return", focused, window, app: "Finder", discards: false });
        assert_eq!((key("3 Objekte löschen"), key("Berichte")), (ASK, Verdict::Allow));
    }

    #[test]
    fn a_control_without_a_readable_name_asks() {
        for label in ["", " ", "\u{200b}", "\u{ad}\u{200f}", "🗑", "🗑\u{fe0f}", "✉", "➤", "\u{f1f8}", "\u{e0a2}", "⌫", "↵", "🛒", "📤", "🗑 3", "3 🗑", "🛒 2"] {
            assert_eq!(press(label), ASK, "{label:?}");
        }
        for label in ["…", "×", "+", "–", "‹", "›", "←", "▶", "☰", "⌘", "・", "★", "?", "$", "…。", "5", "①", "12:30"] {
            assert_eq!(press(label), Verdict::Allow, "{label:?}");
        }
    }

    #[test]
    fn share_and_sign_ask_in_english() {
        for label in ["Share", "Share…", "Share with Dana", "Save and share", "Sign", "Sign document", "Review and sign", "Sign here", "Review & Sign", "Agree ＆ Sign", "Review/Sign", "Save + Share",
            "Save and share with Dana", "Sign in and share", "Share permanent link"] {
            assert_eq!((press(label), press_class(&button(label), "Dana")), (ASK, Some("send")), "{label}");
        }
    }

    #[test]
    fn a_rule_gets_the_class_of_what_is_done() {
        // The Dutch "permanent" and "definitief" say nothing of it, and leaving an account sends nothing.
        for (label, class) in [("Send permanent link", Some("send")), ("Publish permanent post", Some("send")), ("Sign Out", None), ("Sign out of iCloud", None), ("Cancel and Sign Out", None)] {
            assert_eq!((press(label), press_class(&button(label), "Dana")), (ASK, class), "{label}");
        }
        for (title, class) in [("Send permanent link?", "send"), ("Endgültig fortfahren?", "delete"), ("Der Post wird gelöscht", "delete")] {
            assert_eq!(press_class(&button("OK"), title), Some(class), "{title}");
        }
    }

    #[test]
    fn a_foreign_reply_asks_only_with_a_draft() {
        for label in ["Antworten", "Répondre", "Responder", "返信", "답장", "回复", "जवाब दें"] {
            let reply = |draft| judge(&Check::Press { target: Some(Target { draft, ..button(label) }), window: "Dana" });
            assert_eq!((reply(true), reply(false)), (ASK, Verdict::Allow), "{label}");
        }
    }
}
