//! Rich/Typer-inspired help renderer for clap commands.

use clap::{Arg, ArgAction, Command, CommandFactory};
use owo_colors::OwoColorize;

use crate::cli::Cli;

const MIN_WIDTH: usize = 72;
const MAX_WIDTH: usize = 120;
const FALLBACK_WIDTH: usize = 100;

fn terminal_width() -> usize {
    terminal_size::terminal_size()
        .map(|(w, _)| (w.0 as usize).clamp(MIN_WIDTH, MAX_WIDTH))
        .unwrap_or(FALLBACK_WIDTH)
}

fn value_type_label(arg: &Arg) -> &'static str {
    let takes_value = matches!(
        arg.get_action(),
        ArgAction::Set | ArgAction::Append
    );
    if !takes_value {
        return "";
    }

    let id = arg.get_id().as_str();
    let val_hint = arg
        .get_value_names()
        .and_then(|names| names.first())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if matches!(id, "directory" | "output_dir")
        || matches!(val_hint.as_str(), "directory" | "output_dir" | "dir" | "path")
    {
        "<path>"
    } else if matches!(
        id,
        "quality" | "jobs" | "start" | "padding" | "length" | "crf" | "scale" | "fps"
    ) || matches!(
        val_hint.as_str(),
        "quality" | "jobs" | "start" | "padding" | "length" | "crf" | "scale" | "fps" | "int"
    ) {
        "<int>"
    } else {
        "<str>"
    }
}

fn format_defaults(arg: &Arg) -> String {
    let defaults = arg.get_default_values();
    if defaults.is_empty() {
        return String::new();
    }
    let joined = defaults
        .iter()
        .map(|v| v.to_string_lossy())
        .collect::<Vec<_>>()
        .join(", ");
    format!("[default: {joined}]")
}

fn wrap_text(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![text.to_string()];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        if current.is_empty() {
            current.push_str(word);
        } else if current.chars().count() + 1 + word.chars().count() <= width {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(current);
            current = word.to_string();
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

fn pad_visible(s: &str, visible_len: usize, target_width: usize) -> String {
    if visible_len >= target_width {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(target_width - visible_len))
    }
}

fn render_box_top(title: &str, total_width: usize) -> String {
    let title_part = format!("─ {title} ");
    let used = 1 + title_part.chars().count() + 1;
    let fill = total_width.saturating_sub(used);
    let line = format!("╭{title_part}{}╮", "─".repeat(fill));
    format!("{}", line.bright_black())
}

fn render_box_bottom(total_width: usize) -> String {
    let fill = total_width.saturating_sub(2);
    let line = format!("╰{}╯", "─".repeat(fill));
    format!("{}", line.bright_black())
}

fn render_box_row(content: &str, visible_len: usize, inner_width: usize) -> String {
    let padded = pad_visible(content, visible_len, inner_width);
    format!("{} {padded} {}", "│".bright_black(), "│".bright_black())
}

fn render_arguments_box(args: &[&Arg], total_width: usize) -> String {
    let inner = total_width.saturating_sub(4);
    let name_w = args
        .iter()
        .map(|a| a.get_id().as_str().chars().count())
        .max()
        .unwrap_or(4)
        .max(6);
    let type_w = 6; // "<str>", "<path>", "<int>"
    let prefix_w = 2 + name_w + 2 + type_w + 2;
    let desc_w = inner.saturating_sub(prefix_w).max(16);

    let mut out = Vec::new();
    out.push(render_box_top("Arguments", total_width));

    for arg in args {
        let marker_plain = if arg.is_required_set() { "*" } else { " " };
        let marker_styled = if arg.is_required_set() {
            format!("{}", "*".red())
        } else {
            " ".to_string()
        };

        let name = arg.get_id().as_str();
        let type_lbl = value_type_label(arg);
        let type_styled = format!("{}", format!("{type_lbl:<type_w$}").yellow());

        let base_help = arg
            .get_help()
            .map(|h| h.to_string())
            .unwrap_or_default()
            .replace('\n', " ");
        let default_str = format_defaults(arg);
        let req_str = if arg.is_required_set() {
            "[required]"
        } else {
            ""
        };

        let mut full_plain = base_help.clone();
        if !default_str.is_empty() {
            full_plain = format!("{full_plain} {default_str}");
        }
        if !req_str.is_empty() {
            full_plain = format!("{full_plain} {req_str}");
        }

        let wrapped = wrap_text(full_plain.trim(), desc_w);
        for (idx, line) in wrapped.iter().enumerate() {
            let styled_line = style_meta_suffix(line);
            if idx == 0 {
                let row = format!(
                    "{marker_styled} {:<name_w$}  {type_styled}  {styled_line}",
                    name.bold()
                );
                let vis = format!(
                    "{marker_plain} {name:<name_w$}  {type_lbl:<type_w$}  {line}"
                )
                .chars()
                .count();
                out.push(render_box_row(&row, vis, inner));
            } else {
                let indent = " ".repeat(prefix_w);
                let row = format!("{indent}{styled_line}");
                let vis = prefix_w + line.chars().count();
                out.push(render_box_row(&row, vis, inner));
            }
        }
    }

    out.push(render_box_bottom(total_width));
    out.join("\n")
}

fn style_meta_suffix(line: &str) -> String {
    let mut s = line.to_string();
    if let Some(pos) = s.find("[required]") {
        let before = &s[..pos];
        let after = &s[pos + "[required]".len()..];
        s = format!("{before}{}{after}", "[required]".red());
    }
    if let Some(pos) = s.find("[default:") {
        if let Some(end_rel) = s[pos..].find(']') {
            let end = pos + end_rel + 1;
            let before = s[..pos].to_string();
            let mid = s[pos..end].to_string();
            let after = s[end..].to_string();
            s = format!("{before}{}{after}", mid.bright_black());
        }
    }
    s
}

fn render_options_box(opts: &[&Arg], total_width: usize) -> String {
    let inner = total_width.saturating_sub(4);
    let long_w = opts
        .iter()
        .filter_map(|a| a.get_long())
        .map(|l| l.chars().count() + 2)
        .max()
        .unwrap_or(6)
        .max(10);
    let short_w = 2; // "-x"
    let type_w = 6;
    let prefix_w = long_w + 2 + short_w + 2 + type_w + 2;
    let desc_w = inner.saturating_sub(prefix_w).max(16);

    let mut out = Vec::new();
    out.push(render_box_top("Options", total_width));

    for opt in opts {
        let long_plain = opt
            .get_long()
            .map(|l| format!("--{l}"))
            .unwrap_or_default();
        let short_plain = opt
            .get_short()
            .map(|s| format!("-{s}"))
            .unwrap_or_default();
        let type_lbl = value_type_label(opt);

        let long_styled = format!("{}", format!("{long_plain:<long_w$}").bright_cyan());
        let short_styled = format!("{}", format!("{short_plain:<short_w$}").bright_green());
        let type_styled = format!("{}", format!("{type_lbl:<type_w$}").yellow());

        let base_help = opt
            .get_help()
            .map(|h| h.to_string())
            .unwrap_or_default()
            .replace('\n', " ");
        let default_str = format_defaults(opt);
        let full_plain = if default_str.is_empty() {
            base_help
        } else {
            format!("{base_help} {default_str}")
        };

        let wrapped = wrap_text(full_plain.trim(), desc_w);
        for (idx, line) in wrapped.iter().enumerate() {
            let styled_line = style_meta_suffix(line);
            if idx == 0 {
                let row = format!("{long_styled}  {short_styled}  {type_styled}  {styled_line}");
                let vis = format!(
                    "{long_plain:<long_w$}  {short_plain:<short_w$}  {type_lbl:<type_w$}  {line}"
                )
                .chars()
                .count();
                out.push(render_box_row(&row, vis, inner));
            } else {
                let indent = " ".repeat(prefix_w);
                let row = format!("{indent}{styled_line}");
                let vis = prefix_w + line.chars().count();
                out.push(render_box_row(&row, vis, inner));
            }
        }
    }

    out.push(render_box_bottom(total_width));
    out.join("\n")
}

fn render_commands_box(cmds: &[&Command], total_width: usize) -> String {
    let inner = total_width.saturating_sub(4);
    let name_w = cmds
        .iter()
        .map(|c| c.get_name().chars().count())
        .max()
        .unwrap_or(6)
        .max(10);
    let prefix_w = name_w + 2;
    let desc_w = inner.saturating_sub(prefix_w).max(16);

    let mut out = Vec::new();
    out.push(render_box_top("Commands", total_width));

    for cmd in cmds {
        let name = cmd.get_name();
        let name_styled = format!("{}", format!("{name:<name_w$}").bright_cyan());
        let about = cmd
            .get_about()
            .map(|a| a.to_string())
            .unwrap_or_default()
            .replace('\n', " ");
        let wrapped = wrap_text(about.trim(), desc_w);
        for (idx, line) in wrapped.iter().enumerate() {
            if idx == 0 {
                let row = format!("{name_styled}  {line}");
                let vis = format!("{name:<name_w$}  {line}").chars().count();
                out.push(render_box_row(&row, vis, inner));
            } else {
                let indent = " ".repeat(prefix_w);
                let row = format!("{indent}{line}");
                let vis = prefix_w + line.chars().count();
                out.push(render_box_row(&row, vis, inner));
            }
        }
    }

    out.push(render_box_bottom(total_width));
    out.join("\n")
}

fn highlight_example_cmd(cmd: &str) -> String {
    let mut parts = Vec::new();
    for token in cmd.split_whitespace() {
        if token.starts_with("--") && token.len() > 2 {
            parts.push(format!("{}", token.bright_cyan()));
        } else if token.starts_with('-')
            && token.len() == 2
            && token.as_bytes()[1].is_ascii_alphabetic()
        {
            parts.push(format!("{}", token.bright_green()));
        } else {
            parts.push(token.to_string());
        }
    }
    parts.join(" ")
}

fn render_examples(after_help: &str) -> String {
    let lines: Vec<&str> = after_help
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case("examples:"))
        .collect();

    if lines.is_empty() {
        return String::new();
    }

    let pairs: Vec<(&str, Option<&str>)> = lines
        .into_iter()
        .map(|line| match line.split_once('#') {
            Some((left, right)) => (left.trim(), Some(right.trim())),
            None => (line.trim(), None),
        })
        .collect();

    let cmd_col = pairs
        .iter()
        .map(|(cmd, _)| cmd.chars().count())
        .max()
        .unwrap_or(0);

    let mut out = Vec::new();
    out.push(format!("{}", "Examples:".bold()));
    for (cmd, comment) in pairs {
        let highlighted = highlight_example_cmd(cmd);
        let pad = cmd_col.saturating_sub(cmd.chars().count());
        match comment {
            Some(text) => out.push(format!(
                "  {highlighted}{}  {}",
                " ".repeat(pad),
                format!("# {text}").bright_black()
            )),
            None => out.push(format!("  {highlighted}")),
        }
    }
    out.join("\n")
}

fn format_usage(cmd_path: &[&str], cmd: &Command) -> String {
    let mut parts: Vec<String> = cmd_path.iter().map(|s| s.to_string()).collect();
    parts.push("[OPTIONS]".to_string());

    if cmd.has_subcommands() {
        parts.push("<COMMAND>".to_string());
    } else {
        for arg in cmd.get_positionals() {
            let name = arg.get_id().as_str().to_ascii_uppercase();
            if arg.is_required_set() {
                parts.push(format!("<{name}>"));
            } else {
                parts.push(format!("[{name}]"));
            }
        }
    }

    format!("{} {}", "Usage:".yellow().bold(), parts.join(" "))
}

/// Render Rich-style help for the target command inside `Cli`.
pub fn render_command_help(cmd_path: &[&str], cmd: &Command) -> String {
    let width = terminal_width();
    let mut sections = Vec::new();

    sections.push(format_usage(cmd_path, cmd));

    if let Some(about) = cmd.get_about() {
        let text = about.to_string();
        if !text.trim().is_empty() {
            sections.push(text.trim().to_string());
        }
    }

    let positionals: Vec<&Arg> = cmd.get_positionals().collect();
    if !positionals.is_empty() {
        sections.push(render_arguments_box(&positionals, width));
    }

    let mut options: Vec<&Arg> = cmd
        .get_arguments()
        .filter(|a| !a.is_positional() && !a.is_hide_set())
        .collect();

    // Ensure --help appears at the bottom of the options box
    options.sort_by_key(|a| {
        let id = a.get_id().as_str();
        match id {
            "help" => 2,
            "version" => 1,
            _ => 0,
        }
    });

    if !options.is_empty() {
        sections.push(render_options_box(&options, width));
    }

    let subcommands: Vec<&Command> = cmd
        .get_subcommands()
        .filter(|c| !c.is_hide_set() && c.get_name() != "help")
        .collect();
    if !subcommands.is_empty() {
        sections.push(render_commands_box(&subcommands, width));
    }

    if let Some(after) = cmd.get_after_help() {
        let examples = render_examples(&after.to_string());
        if !examples.is_empty() {
            sections.push(examples);
        }
    }

    sections.join("\n\n")
}

/// Resolve the subcommand targeted by CLI `args` (skipping argv[0]) and render its help.
pub fn render_help_for_args(args: &[String]) -> String {
    let mut cmd = Cli::command();
    cmd.build();

    let mut path: Vec<String> = vec!["icli".to_string()];
    let mut current = cmd;

    let tokens = args.iter().skip(1);
    for token in tokens {
        if token == "help" && path.len() == 1 {
            continue;
        }
        if token.starts_with('-') {
            continue;
        }
        let next = current
            .get_subcommands()
            .find(|sub| sub.get_name() == token && sub.get_name() != "help")
            .cloned();
        if let Some(sub) = next {
            path.push(sub.get_name().to_string());
            current = sub;
        } else {
            break;
        }
    }

    let path_refs: Vec<&str> = path.iter().map(String::as_str).collect();
    render_command_help(&path_refs, &current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_root_and_subcommand_help_with_boxes() {
        let root = render_help_for_args(&["icli".into(), "--help".into()]);
        assert!(root.contains("Usage:"));
        assert!(root.contains("icli [OPTIONS] <COMMAND>"));
        assert!(!root.contains("icli.exe"));
        assert!(root.contains("╭─ Commands "));
        assert!(root.contains("╭─ Options "));
        assert!(root.contains("Examples:"));

        let img = render_help_for_args(&["icli".into(), "img".into(), "--help".into()]);
        assert!(img.contains("╭─ Arguments "));
        assert!(img.contains("╭─ Options "));
        assert!(img.contains("--format"));
        assert!(img.contains("--clear-original"));
        assert!(img.contains("[default: webp]"));
        assert!(img.contains("Examples:"));

        let webp = render_help_for_args(&["icli".into(), "webp".into(), "--help".into()]);
        assert!(webp.contains("╭─ Arguments "));
        assert!(webp.contains("[default: 90]"));
        assert!(webp.contains("<path>"));
        assert!(webp.contains("<int>"));

        let seq = render_help_for_args(&[
            "icli".into(),
            "rename".into(),
            "seq".into(),
            "--help".into(),
        ]);
        assert!(seq.contains("icli rename seq [OPTIONS] [BASE_NAME]"));
        assert!(seq.contains("╭─ Arguments "));
        assert!(seq.contains("--type"));

        let strip = render_help_for_args(&[
            "icli".into(),
            "rename".into(),
            "strip".into(),
            "--help".into(),
        ]);
        assert!(strip.contains("--type"));
        assert!(strip.contains("╭─ Arguments "));

        let video = render_help_for_args(&["icli".into(), "video".into(), "--help".into()]);
        assert!(video.contains("╭─ Arguments "));
        assert!(video.contains("[default: tiny]"));
        assert!(video.contains("--no-audio"));
        assert!(video.contains("--mute"));
        assert!(video.contains("--force"));
        assert!(video.contains("--trim"));
        assert!(video.contains("<int>"));
        assert!(video.contains("<path>"));

        let clean = render_help_for_args(&["icli".into(), "clean".into(), "--help".into()]);
        assert!(clean.contains("--suffix"));

        let restore = render_help_for_args(&["icli".into(), "restore".into(), "--help".into()]);
        assert!(restore.contains("--all"));
        assert!(restore.contains("--type"));
        assert!(restore.contains("--swap"));
        assert!(restore.contains("--dry-run"));
    }
}
