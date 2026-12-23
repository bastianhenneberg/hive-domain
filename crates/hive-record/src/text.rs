//! Checks on text a person (or a model) types. Shared by every record module.

/// What is wrong with a text field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextProblem {
    /// A control (Cc) or format (Cf) character.
    Control,
    /// More characters than allowed.
    TooLong,
}

/// A one-line text (title, location, name): no control or format characters (Cc, Cf), at most
/// `max` characters.
///
/// # Errors
/// [`TextProblem`] for the first rule the text breaks.
pub fn check_line(s: &str, max: usize) -> Result<(), TextProblem> {
    if s.chars().any(|c| c.is_control() || is_format(c)) {
        return Err(TextProblem::Control);
    }
    if s.chars().count() > max {
        return Err(TextProblem::TooLong);
    }
    Ok(())
}

/// A long text (description): line breaks and tabs allowed, other control and format
/// characters not.
///
/// # Errors
/// [`TextProblem`] for the first rule the text breaks.
pub fn check_text(s: &str, max: usize) -> Result<(), TextProblem> {
    if s.chars()
        .any(|c| (c.is_control() && !matches!(c, '\n' | '\r' | '\t')) || is_format(c))
    {
        return Err(TextProblem::Control);
    }
    if s.chars().count() > max {
        return Err(TextProblem::TooLong);
    }
    Ok(())
}

/// Unicode general category Cf (format), the ranges that occur in practice: soft hyphen,
/// zero-width and bidi controls, BOM, interlinear annotation, tags.
#[must_use]
pub fn is_format(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{0600}'..='\u{0605}' | '\u{061C}' | '\u{06DD}' | '\u{070F}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}' | '\u{E0001}'
        | '\u{E0020}'..='\u{E007F}')
}
