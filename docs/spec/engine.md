# VIMEK engine specification

This document defines how the VIMEK typing engine (`crates/vimek-core`) behaves. It is written
from Vietnamese orthography and from the observable behaviour of the input methods it supports,
not from any other program's source code. Tests are written against this document and the public
API listed at the end.

Terms: a **key** is one character the keyboard produces (after Shift and Caps Lock). A **word**
is the run of word keys typed since the last break. The **screen** is what the engine has put in
the document for the current word.

## 1. Letters, marks and tones

A Vietnamese letter is a base letter plus at most one **mark** and, for vowels, the syllable's
**tone**.

| Mark | Letters |
| --- | --- |
| circumflex | â ê ô |
| breve | ă |
| horn | ơ ư |
| stroke | đ |

Tones: none, sắc (á), huyền (à), hỏi (ả), ngã (ã), nặng (ạ). A syllable carries one tone, shown
on one vowel (see 4).

Vowels: a ă â e ê i o ô ơ u ư y. Every other letter is a consonant.

Case: each letter keeps the case of the key that created it. A mark or tone key never changes the
case of the letter it modifies.

## 2. Input methods

### 2.1 Telex

| Key | Effect |
| --- | --- |
| `s` `f` `r` `x` `j` | tone sắc, huyền, hỏi, ngã, nặng |
| `z` | remove the tone |
| `a` `e` `o` | circumflex on an `a`, `e` or `o` of the word (the same letter as the key) |
| `w` | horn or breve, see below; alone, it types `ư` |
| `d` | stroke on the word's first letter if it is `d` |
| `[` `]` | type `ơ`, `ư` (`{` `}`: `Ơ`, `Ư`) |

`w` looks, in this order, for: a `u` directly followed by `o` in the vowel group (both get a horn:
`ươ`), a `u` (`ư`), an `o` (`ơ`), an `a` (`ă`). The first target whose result is acceptable (see
5) is used. When no target exists, `w` types `ư` if that is acceptable, otherwise a plain `w`.

### 2.2 VNI

| Key | Effect |
| --- | --- |
| `1` `2` `3` `4` `5` | tone sắc, huyền, hỏi, ngã, nặng |
| `0` | remove the tone |
| `6` | circumflex on an `a`, `e` or `o` (the last one that gives an acceptable word) |
| `7` | horn: `uo` together, else `u`, else `o` |
| `8` | breve on `a` |
| `9` | stroke on a leading `d` |

### 2.3 Simple Telex 1 and 2

Simple Telex 1 is Telex without `[` `]` `{` `}` and without the lone `w` → `ư`: a `w` with no
target is a plain `w`.

Simple Telex 2 is Simple Telex 1 where a mark key (`aa` `ee` `oo` `w` `dd`) changes only the letter
typed directly before it. Tone keys still work anywhere after a vowel.

### 2.4 Free placement

In Telex, VNI and Simple Telex 1, mark and tone keys may come anywhere after the letter they
change: `tieengs`, `tiengse`, `tienges` all give `tiếng`. When the vowel group grows or a final
consonant arrives, the tone moves to its correct vowel (see 4).

### 2.5 Undo by repeating

Pressing a mark or tone key again on a letter that already carries that mark or tone removes it
and types the key as a plain letter: `aaa` → `aa`, `ass` → `as`, `ddd` → `dd`, `uww` → `uw`,
`a11` → `a1`. After such an undo the rest of the word is typed literally: no key in it changes
any letter until the next break (`asss` → `ass`).

A lone `ư` typed with `w`, followed by `w`, becomes a plain `w`. Likewise, pressing the same Telex
bracket key twice in a row (`[[`, `]]`, `{{`, `}}`) undoes the `ơ`/`ư` and leaves that bracket
as a plain character (`[[` → `[`, `[[[` → `[[`), after which the rest of the word is literal.

Telex `z` (VNI `0`) on a word without a tone is a plain letter (digit).

A mark key on a letter with a different mark replaces it: `aw` then `a` gives `â` (`ă` → `â`),
`oo` then `w` gives `ơ`.

### 2.6 Keys that are not transformations

A tone or mark key that finds no target, or whose result is not acceptable (5), is typed as a
plain character.

## 3. Optional shortcuts

All are off by default.

- **Quick Telex** (`quick_telex`): at the start of a word, a doubled consonant becomes a pair:
  `cc` → `ch`, `gg` → `gi`, `kk` → `kh`, `nn` → `ng`, `pp` → `ph`, `qq` → `qu`, `tt` → `th`.
- **Quick initial** (`quick_initial`): as the first key of a word, `f` → `ph`, `j` → `gi`,
  `w` → `qu`.
- **Quick final** (`quick_final`): directly after a vowel, `g` → `ng`, `h` → `nh`, `k` → `ch`,
  when the result is acceptable.

For quick Telex and quick final, the second letter of a pair is uppercase only if the key is
uppercase and every letter already in the word is uppercase (`CC` → `CH`, `Cc` → `Ch`, `AG` → `ANG`,
`aG` → `aNg`). A quick initial starts the word, so only its first letter follows the key's case and
the second is lowercase (`F` → `Ph`).

## 4. Where the tone goes

Split the syllable into initial consonants, vowel group and final consonants. `gi` followed by
another vowel, and `qu` (u without a mark) followed by a vowel, belong to the initial: the
vowel group of `già` is `a`, of `quý` is `y`; in `gì` the `i` is the vowel.

1. If the vowel group has letters with a circumflex, breve or horn, the tone goes on the last
   of them (`ườ`, `uố`, `iế`, `uyề`, `ứa`).
2. Otherwise, with one vowel: on it.
3. Otherwise, with a final consonant: on the last vowel (`hoàn`, `huỳnh`, `toán`).
4. Otherwise, with three vowels: on the middle one (`ngoài`, `khuỷu`).
5. Otherwise (two vowels, no final): on the first (`hài`, `mùa`, `của`), except `oa`, `oe`,
   `uy` with **modern tone placement** (`modern_tone`, off by default), which put it on the
   second: `hoà`, `hoè`, `thuỷ` instead of `hòa`, `hòe`, `thủy`.

## 5. Spelling

### 5.1 Syllables

Initials: none, b c ch d đ g gh gi h k kh l m n ng ngh nh p ph qu r s t th tr v x. With
`allow_foreign_consonants`, also f j w z.

Vowel groups and the finals each allows (`-` means no final):

| Group | Finals |
| --- | --- |
| a | - c ch m n ng nh p t |
| ă, â | c m n ng p t |
| e | - c m n ng p t |
| ê | - ch m n nh p t |
| i | - ch m n nh p t |
| o, ô | - c m n ng p t |
| ơ | - m n p t |
| u | - c m n ng p t |
| ư | - c m n ng t |
| y | - |
| ai ao au ay âu ây eo êu ia iu oi ôi ơi ua ui uơ ưa ưi ưu iêu yêu oai oao oay oeo uây uôi uya uyu ươi ươu | - |
| iê, uô, ươ | c m n ng p t (`uô` has no p) |
| yê | m n ng t |
| oa | - c ch m n ng nh p t |
| oă | c m n ng t |
| oe | - n t |
| oo | c ng |
| uâ | n ng t |
| uê | - ch n nh |
| uy | - ch n nh p t |
| uyê | n t |

Further rules:

- `k`, `gh`, `ngh` only before i, e, ê, y; `c`, `g`, `ng` never before e, ê, i, y, except that
  `g` + `i` forms `gi` (`gì`, `gìn`).
- `q` only as `qu`.
- After `gi`, the vowel group may also be read with that `i`, so `gi` + `ê` takes the finals of
  `iê`: `giếng`, `giềng`, `giết`.
- A group starting with `iê` needs an initial; a group starting with `yê` has no initial or `qu`.
- With final c, ch, p or t the tone is none, sắc or nặng.
- Only the first letter may be `đ`. A syllable is one initial, one vowel group, one final: a vowel
  after a final consonant makes the word invalid. A digit or symbol in the word makes it invalid.

### 5.2 Acceptable while typing

While a word is being typed it is **acceptable** if it can still become a valid syllable by
typing more: marks may still be added to letters without one (`tuong` can become `tương`), the
vowel group may still grow when there is no final yet (`u` can become `uô`), a final may still
grow (`n` → `ng`, `c` → `ch`), and an initial with no vowel yet only has to begin a valid initial
(`ng` → `ngh`, `q` → `qu`).

### 5.3 Spell checking

With `spell_check` on (default), a tone or mark is applied only when the result is acceptable;
otherwise the key is typed as a plain letter. With it off, a tone or mark is applied whenever the
word has a target for it.

With `spell_check` and `restore_invalid` (both default on), a word that has been transformed
(any mark, tone, lone `ư` or shortcut of 3 applied) is put back as the keys typed:

- as soon as a key makes it unacceptable (`windows`: `w` gives `ư`, `ưi` is acceptable, `n` makes
  it `ưin`, so the screen becomes `win` and the rest is typed literally); the rest of the word is
  then literal;
- when the word ends (a break, 6) and it is not a complete valid syllable (`aa ` → `aa `, since
  `â` needs a final). A word without any vowel is never restored, either while typing or at its end (`dd ` → `đ `, `ddc ` → `đc `).

### 5.4 Completing `ươ`

When a word ends with the vowel group `ươ` and no final, it becomes `uơ` (`thuowr` → `thuở`).
While typing, `ư` followed by a plain `o` gets a horn on the `o` as soon as a final consonant or
`i`/`u` follows (`dduwongf` → `đường`).

### 5.5 Typo repair

With `typo_repair` (default on), `spell_check` on and Vietnamese mode, a word that is not a
complete valid syllable when it ends (a break, 6) may be replaced by the word one slip of the
fingers away. Only the key sequence is edited, then composed by the normal rules:

- tier 1: two neighbouring keys swapped (`haongf` → `hoangf`), or a key pressed twice dropped
  (`ddid` → `did` → `đi`, `ccuar` → `cuar`);
- tier 2: one key added that is often left out: `h g w u i n` (VNI: `h g u i n`), or a copy of a
  neighbouring `a e o d` (Telex), counting for 1/20.

Repair needs syllable counts (`SyllableCounts`, from the AI bundle's `syllables.json`); without
them nothing is repaired. Candidates must compose without a restore, keep one tone key after the
first vowel, and form a complete valid syllable. The most common one is used when it occurs at
least 300 times, three times as often as the next distinct word, and twenty times as often as the
keys taken literally; keys that already spell a word seen 30 times or more (`over`) are left alone.

A word is never repaired when it has no vowel (`ddc` → `đc`), fewer than 4 or more than 11 keys, a
key that is not a letter or digit, a doubled tone or horn key (Telex `s f r x j z w`, VNI digits:
an undo on purpose, `pass`), or no sign of Vietnamese marks (Telex: a tone key last after a vowel,
a doubled `a e o d`, or `w` after `u o a`; VNI: a digit). Backspace over the following space
revives the repaired word; with `escape_restores`, Esc then gives back the keys as typed.

## 6. Word boundaries

Word keys: letters; in Telex also `[ ] { }`; in VNI also digits. In English mode, letters and
digits. Every other character (space, punctuation, Enter, Tab, Telex digits, …) is a **break**: the
word ends, the break key is typed after any change the end of the word causes (restore 5.3,
`uơ` 5.4, macros 8).

Navigation keys, mouse clicks, focus changes and shortcuts with Ctrl/Alt/Win end the word
without changing it (`Key::Break`, or `reset()`).

Backspace with no current word (and no word to revive) makes the sentence state unknown (7).
Backspace removes the last letter of the word: the remaining letters keep their marks, the tone
stays while a vowel remains, and moves if its vowel changes (`hoán` ⌫ → `hóa`). Right after a
break that was a single space, Backspace deletes the space and the previous word becomes the
current word again, so it can still be changed (`tieeng ` ⌫ `s` → `tiếng`).

## 7. Auto-capitalisation

With `auto_capitalize` (off by default), the first letter of a sentence is made uppercase: after
`.`, `!` or `?` followed by a space, and after Enter. The state starts unknown (no capital) and
is forgotten by `reset()` and `Key::Break`.

## 8. Macros (text expansion)

A macro maps an abbreviation to a text. With `macros` on, when a word ends and the word as shown
(or else the keys as typed) equals an abbreviation, it is replaced by the text, then the break key
is typed. Abbreviations may also include symbols and digits (such as `/-`, `/wb`, `/in41`); when a
non-whitespace break key extends a valid macro prefix, expansion waits so longer abbreviations can
complete, and expands at the following break key. With `macro_in_english`, macros also work in
English mode.

With `macro_auto_caps` (default on) the match ignores case, and the text follows the case of what
was typed: all uppercase (two letters or more) → the text in uppercase; first letter uppercase →
the text with its first letter uppercase; otherwise the text as written. Without it, the match
is exact.

`MacroTable::import_text` and `MacroTable::import_bytes` auto-detect and import macro files from
VIMEK, EVKey, UniKey, OpenKey, GoTiengViet, and plain `key=value` lists across UTF-8 and UTF-16
encodings.

## 9. Escape

With `escape_restores` (off by default), Esc on a transformed word puts back the keys typed for it
and the Esc key itself is consumed; the rest of the word is then typed literally (`tieeng` Esc `s`
→ `tieengs`). Otherwise Esc passes through.

## 10. Character sets

The engine writes text in one of these character sets:

| Charset | Form |
| --- | --- |
| Unicode | precomposed (NFC) |
| UnicodeCombining | canonical decomposition (NFD); `đ` stays one character |
| Cp1258 | letters with circumflex, breve, horn precomposed (`â ă ê ô ơ ư đ`), tone as a combining mark (U+0300, U+0301, U+0303, U+0309, U+0323) |
| Tcvn3 | TCVN 5712:1993 (VN3) bytes, as Windows-1252 characters |
| VniWindows | VNI Windows bytes (letter + accent byte), as Windows-1252 characters |
| Viqr | conversion only: `a' a` a? a~ a. a^ a( o+ u+ dd` |

Legacy byte charsets are exchanged as the characters Windows-1252 gives those bytes, which is what
applications using those fonts receive. TCVN3 has no uppercase letters with a tone; they are
written as the lowercase byte.

The backspace counts the engine asks for are counted in these characters.

## 11. Conversion

`convert(text, from, to, options)` decodes `text` from `from`, then optionally changes case
(upper, lower, first letter of each sentence, first letter of each word) and removes marks and
tones, then encodes to `to`. Characters a charset cannot express are kept as they are.

For files and raw byte streams: `decode_file_bytes` decodes UTF-8 (with or without BOM), UTF-16
LE/BE, or raw single-byte TCVN3 / VNI Windows / CP1258 bytes; `encode_file_bytes` writes UTF-8
or single-byte legacy codepage bytes; and `convert_bytes` converts both plain text files and RTF
documents (converting visible text runs and escapes while preserving formatting groups and skipped
destinations).

## 12. Public API (`vimek_core`)

```rust
pub enum InputMethod { Telex, Vni, SimpleTelex1, SimpleTelex2 }
pub enum Charset { Unicode, UnicodeCombining, Cp1258, Tcvn3, VniWindows, Viqr }

pub struct Options {                // Default: see each field
    pub method: InputMethod,        // Telex
    pub charset: Charset,           // Unicode
    pub spell_check: bool,          // true
    pub restore_invalid: bool,      // true
    pub typo_repair: bool,          // true
    pub modern_tone: bool,          // false
    pub quick_telex: bool,          // false
    pub quick_initial: bool,        // false
    pub quick_final: bool,          // false
    pub allow_foreign_consonants: bool, // false
    pub auto_capitalize: bool,      // false
    pub escape_restores: bool,      // false
    pub macros: bool,               // false
    pub macro_in_english: bool,     // false
    pub macro_auto_caps: bool,      // true
}

pub enum Key { Char(char), Backspace, Escape, Break }

/// What the platform does for one key: delete `backspaces` characters before the caret, type
/// `text`, then let the original key through if `pass_key`.
pub struct Output { pub backspaces: usize, pub text: String, pub pass_key: bool }
impl Output { pub fn is_pass(&self) -> bool } // nothing to do but let the key through

pub struct Engine;
impl Engine {
    pub fn new(options: Options) -> Engine;
    pub fn options(&self) -> &Options;
    pub fn set_options(&mut self, options: Options); // ends the word
    pub fn set_macros(&mut self, macros: MacroTable);
    pub fn is_vietnamese(&self) -> bool;             // starts true
    pub fn set_vietnamese(&mut self, on: bool);      // ends the word
    pub fn key(&mut self, key: Key) -> Output;
    pub fn reset(&mut self);                         // caret moved: forget the word
    pub fn word(&self) -> String;                    // current word as shown, in Unicode
    pub fn would_expand_macro(&self, break_char: char) -> bool;
    pub fn has_macro_prefix(&self) -> bool;
    pub fn pop_macro_prefix_char(&mut self) -> bool;
}

pub mod macros {
    pub enum MacroFormat { Vimek, Evkey, Unikey, OpenKey, GoTiengViet, Plain }
    pub struct ImportedMacros { pub format: MacroFormat, pub table: MacroTable }
    pub enum MacroImportError { InvalidEncoding }
}

pub struct MacroTable;
impl MacroTable {
    pub fn new() -> MacroTable;
    pub fn insert(&mut self, abbreviation: &str, text: &str);
    pub fn remove(&mut self, abbreviation: &str) -> bool;
    pub fn lookup(&self, typed: &str, auto_caps: bool) -> Option<String>;
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)>;
    pub fn len(&self) -> usize;
    pub fn to_text(&self) -> String;                 // one `abbreviation<TAB>text` per line, \n \t \\ escaped
    pub fn from_text(text: &str) -> MacroTable;
    pub fn import_text(text: &str) -> ImportedMacros;
    pub fn import_bytes(bytes: &[u8]) -> Result<ImportedMacros, MacroImportError>;
}

pub mod charset {
    pub fn encode(text: &str, to: Charset) -> String;   // from Unicode
    pub fn decode(text: &str, from: Charset) -> String; // to Unicode (NFC)
}
pub mod convert {
    pub enum Case { Keep, Upper, Lower, Sentence, Words }
    pub struct ConvertOptions { pub case: Case, pub strip_marks: bool }
    pub enum FileError { InvalidEncoding }
    pub fn convert(text: &str, from: Charset, to: Charset, options: &ConvertOptions) -> String;
    pub fn decode_file_bytes(bytes: &[u8], from: Charset) -> Result<String, FileError>;
    pub fn encode_file_bytes(text: &str, to: Charset) -> Vec<u8>;
    pub fn convert_bytes(bytes: &[u8], from: Charset, to: Charset, options: &ConvertOptions) -> Result<Vec<u8>, FileError>;
}
```

Every key the engine does not handle comes back as `Output { backspaces: 0, text: "", pass_key:
true }`. When a key's natural effect is exactly what the engine wants (typing a plain letter, or a
Backspace deleting one character), the engine lets the key through rather than retyping it.
