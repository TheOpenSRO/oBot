//! Reading a script from lines of text.
//!
//! One command a line, its words separated by spaces, letters in any case.
//! A line that is empty or starts with `#` is skipped. The commands:
//!
//! - `walk X Y` — walk to the game's X and Y, as its minimap shows them.
//! - `wait SECONDS` — stand for that long; a fraction is taken.
//! - `cast SKILL` — cast a skill on the character: an id, or a name from
//!   the game's skill table (needs `game.media`).
//! - `use ITEM` — use an item: an id, or a name from the game's item table
//!   (needs `game.media`).
//! - `say TEXT` — say a line in the nearby chat; the rest of the line is
//!   the text.
//! - `stop` — end the script here; the lines after it are not read.
//!
//! A line that cannot be read is told in the notes and left out.

use std::time::Duration;

use obot_core::script::Step;

use crate::tables::Tables;

/// Parses the lines of a script. Bad lines are named in `notes`.
pub fn parse(lines: &[String], tables: Option<&Tables>, notes: &mut Vec<String>) -> Vec<Step> {
    let mut steps = Vec::new();
    for (number, line) in lines.iter().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (command, rest) = match line.split_once(char::is_whitespace) {
            Some((command, rest)) => (command.to_ascii_lowercase(), rest.trim()),
            None => (line.to_ascii_lowercase(), ""),
        };
        let step = match command.as_str() {
            "walk" => {
                let words: Vec<&str> = rest.split_whitespace().collect();
                if words.len() != 2 {
                    Err("walk takes an X and a Y".to_owned())
                } else {
                    match (words[0].parse::<f32>(), words[1].parse::<f32>()) {
                        (Ok(x), Ok(y)) if x.is_finite() && y.is_finite() => Ok(Step::Walk { x, y }),
                        _ => Err("walk takes two numbers, X and Y".to_owned()),
                    }
                }
            }
            "wait" => match rest.parse::<f32>() {
                Ok(seconds) if seconds.is_finite() && seconds >= 0.0 => {
                    Ok(Step::Wait(Duration::from_secs_f32(seconds)))
                }
                _ => Err("wait takes a number of seconds, zero or more".to_owned()),
            },
            "cast" => skill(tables, rest).map(|skill| Step::Cast { skill }),
            "use" => item(tables, rest).map(|item| Step::Use { item }),
            "say" if !rest.is_empty() => Ok(Step::Say(rest.to_owned())),
            "say" => Err("say takes a line to say".to_owned()),
            "stop" => break,
            other => Err(format!("the command `{other}` is not one this build knows")),
        };
        match step {
            Ok(step) => steps.push(step),
            Err(why) => notes.push(format!("script line {}: {why}: {line}", number + 1)),
        }
    }
    steps
}

fn skill(tables: Option<&Tables>, word: &str) -> Result<i64, String> {
    if word.is_empty() {
        return Err("cast takes a skill id or name".to_owned());
    }
    if let Ok(id) = word.parse::<i64>() {
        return (id > 0)
            .then_some(id)
            .ok_or_else(|| format!("{id} is not a skill id"));
    }
    let Some(tables) = tables else {
        return Err(format!(
            "\"{word}\" is not a skill id, and without game.media names are not known"
        ));
    };
    tables
        .skills_named(word)
        .first()
        .copied()
        .ok_or_else(|| format!("no skill is named \"{word}\" in your game files"))
}

fn item(tables: Option<&Tables>, word: &str) -> Result<i64, String> {
    if word.is_empty() {
        return Err("use takes an item id or name".to_owned());
    }
    if let Ok(id) = word.parse::<i64>() {
        return (id > 0)
            .then_some(id)
            .ok_or_else(|| format!("{id} is not an item id"));
    }
    let Some(tables) = tables else {
        return Err(format!(
            "\"{word}\" is not an item id, and without game.media names are not known"
        ));
    };
    tables
        .items_named(word)
        .first()
        .copied()
        .ok_or_else(|| format!("no item is named \"{word}\" in your game files"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn reads_the_commands_and_names_the_bad_lines() {
        let mut notes = Vec::new();
        let steps = parse(
            &lines(
                "
# a comment
walk 6437 1029
wait 1.5
cast 113
use 4
say hello there
bogus x
walk one two
stop
walk 1 1
",
            ),
            None,
            &mut notes,
        );
        assert_eq!(
            steps,
            [
                Step::Walk {
                    x: 6437.0,
                    y: 1029.0
                },
                Step::Wait(Duration::from_millis(1500)),
                Step::Cast { skill: 113 },
                Step::Use { item: 4 },
                Step::Say("hello there".to_owned()),
            ]
        );
        // The lines that could not be read are told; the lines after stop
        // are not read at all.
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].contains("script line 8"), "{notes:?}");
        assert!(notes[1].contains("script line 9"), "{notes:?}");
    }

    #[test]
    fn a_name_needs_the_game_files() {
        let mut notes = Vec::new();
        assert!(parse(&lines("cast Group Healing"), None, &mut notes).is_empty());
        assert!(notes[0].contains("game.media"), "{notes:?}");
        let mut notes = Vec::new();
        assert!(parse(&lines("use Copper Sword"), None, &mut notes).is_empty());
        assert!(notes[0].contains("game.media"), "{notes:?}");
    }
}
