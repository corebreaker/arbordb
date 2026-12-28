//! Shared path helpers: the `/` that the text of an access path may start with, the validation of a name,
//! the names that a path takes for steps, and the reading of the text of a value path.

use super::{segment::Segment, steps::Steps};
use crate::error::{AdbError, AdbResult};

/// `text`, that of an access path or of the pattern of an index, without the `/` that it may start with,
/// which stands for the root, where both start in any case.
/// Where a second one follows, the text has an empty segment: it is left whole, for its refusal to tell it as given.
#[inline]
pub(crate) fn strip_root_slash(text: &str) -> &str {
    match text.strip_prefix('/') {
        Some(rest) if !rest.starts_with('/') => rest,
        _ => text,
    }
}

/// Whether an access path takes `name` for a step, to the a-node itself or to its parent, and so holds it as no name.
#[inline]
pub(crate) fn is_step(name: &str) -> bool {
    matches!(name, "." | "..")
}

/// The error of a directory that holds an a-node under `name`, which a path takes for a step.
#[cold]
pub(super) fn held_step(name: &str) -> AdbError {
    AdbError::Corrupt(format!("'{name}' is no name of an a-node"))
}

/// Refuses `name`, one of the text `full` of an access path, where it holds a character that no name holds there.
pub(super) fn validate_name(name: &str, full: &str) -> AdbResult<()> {
    if name.contains(['/', '[', ']']) {
        return Err(reserved_character(name, full));
    }

    Ok(())
}

/// The refusal of a name of the text `full` that holds a character which no name holds there.
#[cold]
fn reserved_character(name: &str, full: &str) -> AdbError {
    AdbError::InvalidPath(format!("reserved character in segment '{name}' of '{full}'"))
}

/// The refusal of a name of the text `full` that is a step, where it cannot be one.
#[cold]
fn reserved_name(name: &str, full: &str) -> AdbError {
    AdbError::InvalidPath(format!("reserved segment '{name}' in '{full}'"))
}

/// What the refusal of `full` tells, the text of a value path that has an empty segment.
/// One that starts with a `/` has it there: it may well be an access path, given in place of a value path.
///
/// It returns no whole error: a call that does, though never made, has each short path take 1.5 ns longer to read.
#[cold]
fn empty_segment(full: &str) -> String {
    if full.starts_with('/') {
        format!("'{full}' starts with a '/', which only an access path may do")
    } else {
        format!("empty segment in '{full}'")
    }
}

/// Reads the segments of `text`, that of a value path other than the root.
#[inline]
pub(super) fn read_steps(text: &str) -> AdbResult<Steps> {
    let mut steps = Steps::Root;

    // What is left to read, from the start of a token on, each token ending at a `/`, or with the text.
    let mut left = Some(text);
    while let Some(rest) = left {
        // The name that the token starts with goes up to the first character that no name holds.
        let end = rest
            .bytes()
            .position(|byte| matches!(byte, b'/' | b'[' | b']'))
            .unwrap_or(rest.len());

        // Most often, it is the whole token.
        let token = match rest.as_bytes().get(end) {
            None | Some(b'/') => &rest[..end],
            Some(_) => rest.split('/').next().unwrap_or(rest),
        };

        match token {
            "" => return Err(AdbError::InvalidPath(empty_segment(text))),
            "." => {} // current path — a no-op
            ".." => {
                // Parent — drop the preceding segment; a `..` past the root is invalid.
                if !steps.pop() {
                    return Err(AdbError::InvalidPath(format!("'{text}' rises above the root")));
                }
            }
            name if name.len() == end => steps.push_read(Segment::Name(name.into())),
            _ => read_token(token, end, text, &mut steps)?,
        }

        left = rest.get(token.len() + 1..);
    }

    Ok(steps)
}

/// Reads `token`, a part of the text `full` between two `/`, into `steps`:
/// the name that ends at `end`, if there is one, then the list indices after it.
fn read_token(token: &str, end: usize, full: &str, steps: &mut Steps) -> AdbResult<()> {
    let (name, mut rest) = token.split_at(end);

    // A `]` with no `[` before it would be a part of the name.
    if rest.starts_with(']') {
        return Err(reserved_character(token.split('[').next().unwrap_or(token), full));
    }

    if name == "." || name == ".." {
        return Err(reserved_name(name, full));
    }

    if !name.is_empty() {
        steps.push_read(Segment::Name(name.into()));
    }

    while !rest.is_empty() {
        if !rest.starts_with('[') {
            return Err(AdbError::InvalidPath(format!("expected '[' in segment of '{full}'")));
        }

        let close = rest
            .find(']')
            .ok_or_else(|| AdbError::InvalidPath(format!("unclosed '[' in '{full}'")))?;
        let digits = &rest[1..close];
        let index: u64 = digits
            .parse()
            .map_err(|_| AdbError::InvalidPath(format!("invalid index '{digits}' in '{full}'")))?;
        steps.push_read(Segment::Index(index));

        rest = &rest[close + 1..];
    }

    Ok(())
}
