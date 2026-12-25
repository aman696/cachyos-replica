//! What the commands need of the mode and of --tools. The slash commands and the panels of `kestrel gui` both ask here, so
//! that no way in allows more than the other.

use crate::agent::Terminals;
use crate::memory::Memory;
use crate::turn::{Config, ToolScope};
use std::path::PathBuf;

pub fn laptop_only(cmd: &str) -> String {
    format!("/{} works in laptop mode only (/mode chat).", cmd)
}

pub fn all_tools_only(cmd: &str) -> String {
    format!("/{} does not work with --tools web, readonly or none.", cmd)
}

pub fn laptop_with_all_tools(cfg: &Config, cmd: &str) -> Result<(), String> {
    match (cfg.chat, cfg.tools) {
        (false, _) => Err(laptop_only(cmd)),
        (_, ToolScope::Full) => Ok(()),
        _ => Err(all_tools_only(cmd)),
    }
}

/// `/goal`: its rounds are turns with all tools, and the user is there to answer their questions.
pub fn goal(cfg: &Config) -> Result<(), String> {
    laptop_with_all_tools(cfg, "goal")
}

/// `/sure`: it runs tests and programs, and the user is there to answer its questions.
pub fn sure(cfg: &Config) -> Result<(), String> {
    if cfg.plain {
        return Err("/sure works on the full screen and in kestrel gui only, where you see its questions and can stop it.".into());
    }
    laptop_with_all_tools(cfg, "sure")
}

/// Files of the laptop go only to a chat that has the laptop's tools.
pub fn files(cfg: &Config) -> Result<(), String> {
    match cfg.chat && cfg.tools == ToolScope::Full {
        true => Ok(()),
        false => Err("Files can be attached only in laptop mode with all tools (/mode chat).".into()),
    }
}

/// "Export Markdown" of `kestrel gui`, as `/copy` and `/handoff`: text of a VM mode stays there unless the user saves an answer.
pub fn export(cfg: &Config) -> Result<(), String> {
    laptop_with_all_tools(cfg, "export").map_err(|_| match cfg.chat {
        true => "Export Markdown does not work with --tools web, readonly or none.".into(),
        false => "Export Markdown works in laptop mode only. In a VM mode, \"save this as NAME\" keeps the last answer.".into(),
    })
}

/// `/memory`
pub fn memory(cfg: &Config) -> Result<&Memory, String> {
    cfg.mem().ok_or("Memory works in laptop mode only (/mode chat); VM modes save nothing.".into())
}

/// `/dossier`. The VM modes have their own: text from there never gets into the list of laptop mode, nor the other way.
pub fn dossiers(cfg: &Config) -> Result<Memory, String> {
    let m = if cfg.chat { cfg.mem().cloned() } else { cfg.memory.as_ref().map(Memory::of_vm) };
    m.ok_or("There is no memory folder for dossiers.".into())
}

/// `/resume`: an old chat can hold private text that a session with fewer tools was not meant to have.
pub fn chats(cfg: &Config) -> Result<&Memory, String> {
    laptop_with_all_tools(cfg, "resume")?;
    cfg.mem().ok_or("There is no memory folder to resume from.".into())
}

/// `/schedule`: the data folder, if this session may use schedules: a session with fewer tools must not start or change tasks.
pub fn schedule_root(cfg: &Config) -> Result<PathBuf, String> {
    laptop_with_all_tools(cfg, "schedule").map_err(|e| if cfg.chat { format!("{} Start kestrel without --tools.", e) } else { e })?;
    cfg.mem().map(|m| m.folder().to_path_buf()).ok_or("There is no data folder for scheduled tasks.".into())
}

/// `/skills`, `/skill` and `/pack`: the data folder that holds them.
pub fn skills(cfg: &Config, cmd: &str) -> Result<PathBuf, String> {
    laptop_with_all_tools(cfg, cmd)?;
    cfg.skills_data().map(|d| d.to_path_buf()).ok_or("There is no data folder for skills.".into())
}

/// `/learn`: the data folder that holds its files. Only for a user who sits at the screen or the page.
pub fn learn(cfg: &Config) -> Result<PathBuf, String> {
    laptop_with_all_tools(cfg, "learn")?;
    if cfg.plain {
        return Err("/learn is used by you in the terminal or in kestrel gui, not in plain mode.".into());
    }
    if !crate::learn::on() {
        return Err("/learn is turned off (KESTREL_LEARN=off).".into());
    }
    cfg.learn_data().map(|d| d.to_path_buf()).ok_or("There is no data folder for /learn.".into())
}

/// `/terminals`, and the terminals in `kestrel gui`.
pub fn terminals(cfg: &Config) -> Result<&Terminals, String> {
    laptop_with_all_tools(cfg, "terminals")?;
    cfg.terminals().ok_or("There are no terminals here.".into())
}

/// `/footprint`: the data folder that holds its dossiers. Only for a user who sits at the screen or the page.
pub fn footprint(cfg: &Config, dark: bool) -> Result<PathBuf, String> {
    if cfg.plain || cfg.tools != ToolScope::Full {
        return Err("/footprint is started by you in the terminal or in kestrel gui, not in plain mode and not with --tools.".into());
    }
    match (cfg.chat, cfg.force_net.as_deref()) {
        (true, _) if dark => return Err("Laptop mode has no dark web. Use /mode dark first, then the same line with --dark.".into()),
        (false, Some("internet")) if dark => return Err("This mode searches only the normal web. Use /mode dark first, then the same line with --dark.".into()),
        (false, Some("none")) => return Err("The direct mode searches nothing. Use /mode chat, or /mode dark for --dark.".into()),
        _ => {}
    }
    let data = cfg.memory.as_ref().map(|m| m.folder().to_path_buf()).ok_or("There is no data folder for dossiers.")?;
    crate::footprint::store::check(&data).map(|()| data)
}

/// The Tor window of `kestrel gui`: a dark web page belongs to the VM modes, as its text does.
pub fn tor_window(cfg: &Config) -> Result<(), String> {
    match cfg.chat {
        true => Err("The Tor window opens in the VM modes only (/mode auto, web or dark).".into()),
        false => Ok(()),
    }
}
