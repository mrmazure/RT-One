//! Pleine et demi-chasse du japonais : « ＡＢＣ１２３ » et « ABC123 », « ｶﾞ » et « ガ » s'écrivent pareil pour chercher et comparer.

use std::borrow::Cow;

/// U+FF61 à U+FF9F, dans l'ordre.
const HALF: &str = "。「」、・ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン゛゜";
const PLAIN: &str = "うかきくけこさしすせそたちつてとはひふへほゝ";
const VOICED: &str = "ゔがぎぐげござじずぜぞだぢづでどばびぶべぼゞ";

/// Une lettre et l'accent qui la suit, réunis : か + ゛ = が. Les Mac écrivent ainsi les noms de fichiers.
fn voiced(c: char, round: bool) -> Option<char> {
    // Les katakana suivent les hiragana, 0x60 plus loin.
    let shift = if ('ァ'..='ヾ').contains(&c) { 0x60 } else { 0 };
    let base = char::from_u32(c as u32 - shift)?;
    let to = if round {
        matches!(base, 'は' | 'ひ' | 'ふ' | 'へ' | 'ほ').then(|| char::from_u32(base as u32 + 2))??
    } else {
        VOICED.chars().nth(PLAIN.chars().position(|p| p == base)?)?
    };
    char::from_u32(to as u32 + shift)
}

/// Lettres et chiffres latins en demi-chasse, katakana en pleine chasse.
pub fn narrow(s: &str) -> Cow<'_, str> {
    if !s.chars().any(|c| matches!(c, '\u{3000}' | '\u{3099}' | '\u{309a}' | '\u{ff01}'..='\u{ffe6}')) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if let '\u{3099}' | '\u{ff9e}' | '\u{309a}' | '\u{ff9f}' = c {
            if let Some(v) = out.chars().last().and_then(|p| voiced(p, matches!(c, '\u{309a}' | '\u{ff9f}'))) {
                out.pop();
                out.push(v);
                continue;
            }
        }
        out.push(match c {
            '\u{3000}' => ' ',
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
            '\u{ff61}'..='\u{ff9f}' => HALF.chars().nth(c as usize - 0xff61).unwrap_or(c),
            '\u{ffe5}' => '¥',
            c => c,
        });
    }
    Cow::Owned(out)
}

/// Texte à comparer ou à chercher : sans la casse ni la chasse, et les accents écrits d'une seule façon. Les noms de fichiers
/// d'un Mac les séparent de leur lettre : sans cela, « noël » tapé au clavier ne trouverait pas un titre qui en vient.
pub fn fold(s: &str) -> String {
    let s = narrow(s);
    if !s.chars().any(|c| matches!(c, '\u{300}'..='\u{36f}')) {
        return s.to_lowercase();
    }
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(&s).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chasse_ignoree() {
        assert_eq!(fold("ＡＢＣ１２３"), fold("abc123"));
        assert_eq!(fold("NOE\u{308}L a\u{300} Ni\u{302}mes"), "noël à nîmes");
        assert_eq!(narrow("ｶﾞﾝﾀﾞﾑ　ﾊﾟｰﾃｨｰ"), "ガンダム パーティー");
        assert_eq!(narrow("か\u{3099}き\u{3099} ハ\u{309a} ウ\u{3099}"), "がぎ パ ヴ");
        assert_eq!(narrow("（ＬＩＶＥ）！￥"), "(LIVE)!¥");
        // Un accent sans lettre à prendre reste.
        assert_eq!(narrow("ﾞア゛"), "゛ア゛");
        assert!(matches!(narrow("Édith Piaf 宇多田ヒカル"), Cow::Borrowed(_)));
        assert_eq!((HALF.chars().count(), PLAIN.chars().count()), (0xff9f - 0xff61 + 1, VOICED.chars().count()));
    }
}
