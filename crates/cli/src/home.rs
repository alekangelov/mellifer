//! `mellifer home`: boxes on which Mellifer goes on while this computer is
//! off. `mellifer --on <box> …` gives any other command to one of them.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use clap::Subcommand;
use mellifer_core::ends::How;
use mellifer_core::remote::{printable, validate_box_name};
use mellifer_protocol::homes::{HomeFile, HomeParams, HomeState, HomeView, folder, method, owner};
use mellifer_protocol::{Client, ClientError, home_dir};

use crate::{Res, client};

#[derive(Subcommand)]
pub enum HomeCmd {
    /// Put Mellifer on a box and let it run there for good. Also brings the
    /// newer version.
    SetUp { name: String },
    /// How they are, and what happened there since you last looked.
    List {
        #[arg(long)]
        json: bool,
    },
    /// End Mellifer on the box. Its chats and goals stay in ~/.mellifer/home
    /// there.
    Remove {
        name: String,
        /// Also if the box can't be reached: it goes on there then.
        #[arg(long)]
        anyway: bool,
    },
}

/// The box that the command is for.
static ON: OnceLock<String> = OnceLock::new();

pub fn on(name: Option<String>) -> Res<()> {
    let Some(name) = name else { return Ok(()) };
    let known =
        validate_box_name(&name).is_ok() && HomeFile::read(&folder(&own(), &name)).is_some();
    if !known {
        return Err(format!("{name} is no always-on home; see: mellifer home list").into());
    }
    let _ = ON.set(name);
    Ok(())
}

pub fn is_on() -> bool {
    ON.get().is_some()
}

/// The folder of this computer's own service.
pub fn own() -> PathBuf {
    let home = home_dir();
    owner(&home).unwrap_or(home)
}

/// To the service the command is for.
pub fn connect() -> Result<Client, ClientError> {
    match ON.get() {
        Some(b) => Client::connect(&folder(&own(), b).join("d.sock")),
        None => Client::connect_default(),
    }
}

pub fn run(cmd: HomeCmd) -> Res<()> {
    match cmd {
        HomeCmd::SetUp { name } => set_up(name)?,
        HomeCmd::List { json } => {
            let all: Vec<HomeView> = client()?.call(method::LIST, ())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&all)?);
                return Ok(());
            }
            if all.is_empty() {
                println!("No box is an always-on home. Make one: mellifer home set-up <box>");
            }
            all.iter().for_each(print);
        }
        HomeCmd::Remove { name, anyway } => {
            let p = HomeParams {
                box_name: name.clone(),
                anyway,
            };
            let _: Vec<HomeView> = client()?.call(method::REMOVE, p)?;
            println!(
                "Mellifer doesn't run on {name} any more. What it knows is in ~/.mellifer/home \
                 there."
            );
        }
    }
    Ok(())
}

fn set_up(name: String) -> Res<()> {
    let mut c = client()?;
    let p = HomeParams {
        box_name: name.clone(),
        anyway: false,
    };
    let mut all: Vec<HomeView> = c.call(method::SET_UP, p)?;
    let mut said = String::new();
    let until = Instant::now() + Duration::from_secs(25 * 60);
    while Instant::now() < until {
        let h = all.into_iter().find(|h| h.box_name == name);
        let h = h.ok_or("it is gone")?;
        let note = printable(h.note.as_deref().unwrap_or(""), 300);
        match h.state {
            HomeState::Up => {
                println!("Mellifer is always on on {name}.");
                if let Some(why) = h.lasting {
                    println!("{}", printable(&why, 300));
                }
                println!("Give it work: mellifer --on {name} goal \"...\" --crew ...");
                return Ok(());
            }
            HomeState::Failed | HomeState::Down | HomeState::Away => return Err(note.into()),
            HomeState::SettingUp | HomeState::Connecting => {}
        }
        if note != said && !note.is_empty() {
            println!("{note}…");
            said = note;
        }
        std::thread::sleep(Duration::from_millis(300));
        all = c.call(method::LIST, ())?;
    }
    Err("it takes too long".into())
}

fn print(h: &HomeView) {
    let state = match h.state {
        HomeState::Up => "running",
        HomeState::Away => "can't be reached",
        HomeState::Down => "not running there",
        HomeState::Failed => "not set up",
        HomeState::SettingUp => "being set up",
        HomeState::Connecting => "connecting",
    };
    let old = match h.old {
        true => "  (update: mellifer home set-up)",
        false => "",
    };
    println!(
        "{}  {state}  {} need you, {} at work, {} schedules{old}",
        h.box_name, h.needs, h.working, h.schedules,
    );
    for t in [&h.note, &h.lasting].into_iter().flatten() {
        println!("  {}", printable(t, 300));
    }
    for n in &h.news {
        let how = match n.how {
            How::Asks => "asks",
            How::Failed => "failed",
            How::Stopped => "stopped",
            How::Done => "done",
        };
        let (title, text) = (printable(&n.title, 120), printable(&n.text, 160));
        println!("  {how}: {title}  {text}");
    }
}
