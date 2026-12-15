//! `obot`: oBot's command-line program.
//!
//! It can log in to an OpenSRO server without a game client, list an
//! account's characters, put one in the world and walk it. That is all the
//! character does there yet; docs/ARCHITECTURE.md has the order of work.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::io::{self, BufRead};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use obot_app::Tables;
use obot_core::{
    Action, Behaviour, Bot, Buffs, EntityId, EntityKind, GameEvent, GameLink, Gauge, Hunt, IdSpace,
    Lane, Loot, Position, Protect, World,
};
use obot_data::Media;
use obot_link_clientless::{ClientError, Session};

mod ctl;
mod nav;
mod run;
mod serve;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The environment variable the password is read from.
const PASSWORD_VAR: &str = "OBOT_PASSWORD";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("version" | "--version" | "-V") => {
            println!("{}", version_line());
            ExitCode::SUCCESS
        }
        Some("help" | "--help" | "-h") => {
            println!("{}", usage());
            ExitCode::SUCCESS
        }
        Some("login") => match LoginArgs::parse(&args[1..]) {
            Ok(login) => match run_login(&login) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("obot: {e}");
                    ExitCode::FAILURE
                }
            },
            Err(e) => {
                eprintln!("obot: {e}\n\n{}", usage());
                ExitCode::from(2)
            }
        },
        Some("run") => match run::run(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("obot: {e}");
                ExitCode::FAILURE
            }
        },
        Some("serve") => match serve::serve(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("obot: {e}");
                ExitCode::FAILURE
            }
        },
        Some("nav") => match nav::nav(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("obot: {e}");
                ExitCode::FAILURE
            }
        },
        Some("ctl") => match ctl::ctl(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("obot: {e}");
                ExitCode::FAILURE
            }
        },
        Some("data") => match &args[1..] {
            [flag, path] if flag == "--media" => match run_data(path) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("obot: {e}");
                    ExitCode::FAILURE
                }
            },
            _ => {
                eprintln!("obot: data needs --media PATH\n\n{}", usage());
                ExitCode::from(2)
            }
        },
        Some(other) => {
            eprintln!("obot: unknown command '{other}'\n\n{}", usage());
            ExitCode::from(2)
        }
    }
}

fn version_line() -> String {
    format!("obot {VERSION} ({}-{})", env::consts::OS, env::consts::ARCH)
}

fn usage() -> String {
    format!(
        "{}\n\n\
         usage: obot <command>\n\n\
         commands:\n  \
         login     log in to an OpenSRO server without a game client\n  \
         run       run a bot from a profile file\n  \
         serve     run a bot from a profile file and serve its API\n  \
         ctl       ask something of a bot that serve runs\n  \
         nav       find a way between two points over your game's own map\n  \
         data      check that the game's tables can be read from your own files\n  \
         version   print the version and the platform it was built for\n  \
         help      print this text\n\n\
         obot login --user NAME [--addr HOST:PORT] [--character NAME]\n           \
         [--register] [--stay SECONDS] [--timeout SECONDS] [--walk DX,DZ]\n           \
         [--media PATH] [--hunt NAME] [--loot]\n           \
         [--potions PERCENT] [--skill ID[:SECONDS]]... [--learn ID]...\n           \
         [--buff ID]... [--area X,Z,RADIUS]\n           \
         [--loot-gold-only] [--loot-skip ID]...\n\n  \
         --addr       the server (default 127.0.0.1:15779)\n  \
         --user       the account\n  \
         --character  enter the world as this character; without it, the\n               \
         account's characters are listed\n  \
         --register   create the account first\n  \
         --stay       seconds to stay in the world (default 10)\n  \
         --timeout    seconds to wait for each answer (default 10)\n  \
         --walk       walk by this offset from where the character arrives, then\n               \
         at the end of the stay ask the server where it has it\n  \
         --media      the Media.pk2 of your own game files: with it the players\n               \
         and NPCs in view are reported as they come and go. Monsters are\n               \
         reported without it\n  \
         --hunt       fight monsters of this name, nearest first, for the stay;\n               \
         'any' fights whatever is nearest. With --walk, the fight starts on the way\n  \
         --loot       pick up what lies on the ground and the character may take\n  \
         --potions    drink a potion from the bag when health or mana is under\n               \
         this percentage. Needs --media, which says which items are potions\n  \
         --skill      with --hunt: use this skill on the monster whenever it is ready.\n               \
         The id is the skill's in the game's skill table. SECONDS is its reuse\n               \
         time, if you know it; without it oBot asks and takes the server's no.\n               \
         Give the flag again for more skills, the one you prefer first\n  \
         --learn      learn this skill on arrival. Give it again for more\n  \
         --buff       keep this skill's buff on the character: use the skill on\n               \
         the character itself whenever its buff is missing. Give it again for more\n  \
         --area       with --hunt: fight only the monsters within RADIUS of the point\n               \
         X,Z, and walk back to it when there is none\n  \
         --loot-gold-only  pick up gold and leave every item\n  \
         --loot-skip  with --loot: leave the items of this id. Give it again for more\n\n  \
         With --media, a skill's reuse time and its cost in mana are read from\n  \
         your game files.\n\n  \
         The password is read from the {PASSWORD_VAR} environment variable, or,\n  \
         when that is not set, from the first line of standard input. It is\n  \
         never taken from the command line.\n\n\
         obot run --profile FILE [--stay SECONDS] [--timeout SECONDS]\n\n  \
         --profile    a TOML file that says where to play, as whom, and what the\n               \
         bot does: hunting, skills, buffs, picking up, potions. It holds no\n               \
         password. docs/PROFILE.md describes it\n  \
         --stay       seconds to run; without it, until the connection ends\n\n\
         obot serve --profile FILE [--listen ADDR:PORT] [--stopped]\n           \
         [--stay SECONDS] [--timeout SECONDS]\n\n  \
         --listen     where the API is served (default {listen}). A loopback\n               \
         address only: the API is not encrypted yet\n  \
         --stopped    the bot follows the game and waits to be started over the API\n\n  \
         The API is gRPC, obot.v1; docs/API.md describes it. Every call needs the\n  \
         token in the {token} environment variable, at least 16 characters.\n\n\
         obot ctl [--api ADDR:PORT] COMMAND\n\n  \
         status | start | stop | inventory | entities | watch [SECONDS]\n  \
         walk X,Z | halt | attack MONSTER | skill ID MONSTER | cast ID\n  \
         learn ID | use SLOT | pickup ITEM\n  \
         buy ITEM QUANTITY | sell SLOT QUANTITY | repair\n  \
         deposit SLOT QUANTITY | withdraw SLOT QUANTITY | revive [here]\n  \
         say TEXT | whisper NAME TEXT | party say TEXT\n  \
         party form PLAYER [exp] [items] [open] | party invite PLAYER\n  \
         party accept | party decline | party leave | party kick PLAYER\n  \
         pet attack PET MONSTER | pet fetch PET ITEM | pet follow PET | pet recall PET\n\n\
         obot nav --data PATH [--map PATH] --frame X/Y --from X,Z [--height Y] --to X,Z [--straight]\n\n  \
         --data       the Data.pk2 of your own game files\n  \
         --map        their Map.pk2, for its list of the map's objects\n  \
         --frame      the zone's frame, as obot login prints it at the arrival\n  \
         --height     the height the character stands at, when you know it\n  \
         --straight   only say where a straight walk between the two ends\n  \
         Each walk from a point of the way to the next is one OpenSRO's server\n  \
         lets through, by its own rule.\n\n\
         obot data --media PATH\n\n  \
         --media      the Media.pk2 of your own game files. oBot ships no game\n               \
         data: it reads yours, and prints how many object rows it found.\n\n\
         In the world the character can walk, stop, fight monsters with and without skills, keep its buffs up, learn a skill, pick items up and drink potions: this build performs no\nother action yet.",
        version_line(),
        listen = obot_api::DEFAULT_LISTEN,
        token = serve::TOKEN_VAR,
    )
}

/// Prints what the fight does. It never acts.
#[derive(Default)]
struct Narrator {
    /// The body the last blow landed on: its next health is printed.
    hit: Option<EntityId>,
    /// The health last printed: it is printed again only when it changes.
    health: Option<Gauge>,
}

impl Behaviour for Narrator {
    fn name(&self) -> &str {
        "narrator"
    }

    fn lane(&self) -> Lane {
        Lane::Instant
    }

    fn priority(&self) -> i32 {
        0
    }

    fn on_event(&mut self, world: &World, event: &GameEvent) {
        match event {
            GameEvent::AttackLanded {
                target,
                damage,
                critical,
            } => {
                let critical = if *critical { " (critical)" } else { "" };
                self.hit = Some(*target);
                println!(
                    "a blow landed on {}: {damage} damage{critical}",
                    id_words(*target)
                );
            }
            GameEvent::AttackRefused { target, reason } => {
                let target = target.map_or(String::new(), |t| format!(" on {}", id_words(t)));
                println!("the server refused the attack{target}: {reason}");
            }
            GameEvent::EntityHealth { id, health } if self.hit == Some(*id) => {
                self.hit = None;
                println!(
                    "  {} has HP {}/{}",
                    id_words(*id),
                    health.current,
                    health.max
                );
            }
            GameEvent::PickedUp {
                id,
                item_id,
                quantity,
                gold,
            } => {
                let what = if *gold {
                    format!("{quantity} gold")
                } else {
                    format!("{quantity} of item {item_id}")
                };
                println!("picked up {}: {what}", id_words(*id));
            }
            GameEvent::PickUpRefused { id, reason } => {
                println!(
                    "the server refused picking up {}: {reason:?}",
                    id_words(*id)
                );
            }
            GameEvent::EntityDied { id } => println!("{} died", id_words(*id)),
            GameEvent::EnteredWorld { zone, position, .. } => println!(
                "the server put the character in zone '{zone}' at {:.1}, {:.1}, {:.1}",
                position.x, position.y, position.z
            ),
            GameEvent::Health(h) if self.health != Some(*h) => {
                self.health = Some(*h);
                println!("the character's HP is {}/{}", h.current, h.max);
            }
            GameEvent::Skills { known, points, .. } => {
                let list = known
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                let list = if list.is_empty() {
                    "no skill".to_owned()
                } else {
                    format!("skill(s) {list}")
                };
                println!("the character knows {list} and has {points} skill point(s)");
            }
            GameEvent::SkillUsed { skill } => println!("used skill {skill}"),
            GameEvent::SkillRefused { skill, reason } => {
                println!("the server refused skill {skill} on the character: {reason}");
            }
            GameEvent::BuffStarted {
                owner,
                skill,
                remaining,
                ..
            } if Some(*owner) == world.me() => {
                let lasts = remaining.map_or(String::new(), |r| {
                    format!(", {:.0} s left", r.as_secs_f32())
                });
                println!("the character has the buff of skill {skill}{lasts}");
            }
            GameEvent::BuffEnded { owner, tokens } if Some(*owner) == world.me() => {
                println!("{} buff(s) of the character ended", tokens.len());
            }
            GameEvent::EntitySpeed { id, speed } if Some(*id) == world.me() => {
                println!("the character's run speed is {speed:.0}");
            }
            GameEvent::SkillLearned { skill } => println!("learned skill {skill}"),
            GameEvent::SkillLearnRefused { skill, reason } => {
                let skill = skill.map_or(String::new(), |s| format!(" skill {s}"));
                println!("the server refused learning{skill}: {reason}");
            }
            GameEvent::ItemUsed { slot } => {
                let slot = slot.map_or(String::new(), |s| format!(" in slot {s}"));
                println!("used the item{slot}");
            }
            GameEvent::ItemUseRefused { slot, reason } => {
                let slot = slot.map_or(String::new(), |s| format!(" in slot {s}"));
                println!("the server refused using the item{slot}: {reason}");
            }
            GameEvent::Bought { item, quantity } => println!("bought {quantity} of item {item}"),
            GameEvent::BuyRefused { reason, .. } => {
                println!("the server refused the buy: {reason}")
            }
            GameEvent::Sold { gold, .. } => match gold {
                Some(gold) => println!("sold, for {gold} gold"),
                None => println!("sold"),
            },
            GameEvent::SellRefused { reason, .. } => {
                println!("the server refused the sale: {reason}");
            }
            GameEvent::Repaired { gold_spent } => println!("repaired, for {gold_spent} gold"),
            GameEvent::RepairRefused { reason } => {
                println!("the server refused the repair: {reason:?}");
            }
            GameEvent::Revived => println!("the character came back from death"),
            GameEvent::ReviveRefused { reason } => {
                println!("the server refused the revive: {reason}");
            }
            _ => {}
        }
    }

    fn decide(&mut self, _world: &World, _now: Duration) -> Option<Action> {
        None
    }
}

/// An action as a person reads it.
fn action_words(action: &Action) -> String {
    match action {
        Action::MoveTo(to) => format!("walk to {:.1}, {:.1}", to.x, to.z),
        Action::Attack(target) => format!("attack {}", id_words(*target)),
        Action::PickUp(item) => format!("pick up {}", id_words(*item)),
        Action::UseItem { slot } => format!("use the item in slot {slot}"),
        Action::UseSkill { skill, target } => {
            format!("use skill {skill} on {}", id_words(*target))
        }
        Action::CastSkill { skill } => format!("use skill {skill} on the character"),
        Action::LearnSkill { skill } => format!("learn skill {skill}"),
        Action::Buy { item, quantity } => format!("buy {quantity} of item {item}"),
        Action::Sell { slot, quantity } => format!("sell {quantity} from slot {slot}"),
        Action::RepairAll => "have everything repaired".to_owned(),
        Action::Deposit { slot, quantity } => format!("store {quantity} from bag slot {slot}"),
        Action::Withdraw { slot, quantity } => {
            format!("take {quantity} from storage slot {slot}")
        }
        Action::Revive {
            at_present_point: true,
        } => "revive here".to_owned(),
        Action::Revive { .. } => "revive at the return point".to_owned(),
        other => format!("{other:?}"),
    }
}

/// An id as a person reads it: the number and the space it is from.
fn id_words(id: EntityId) -> String {
    match id.space {
        IdSpace::Monster => format!("monster {}", id.raw),
        IdSpace::GroundItem => format!("ground item {}", id.raw),
        _ => format!("object {}", id.raw),
    }
}

fn kind_word(kind: EntityKind) -> &'static str {
    match kind {
        EntityKind::Player => "player",
        EntityKind::Monster => "monster",
        EntityKind::Npc => "NPC",
        EntityKind::Cos => "pet or ride",
        EntityKind::GroundItem => "item on the ground",
        _ => "body",
    }
}

/// Reads the object table from the player's archive and prints how much of
/// it there is: counts only, never the table's contents.
fn run_data(media: &str) -> Result<(), String> {
    let media = Media::open(media).map_err(|e| e.to_string())?;
    let (objects, parts) = media.objects().map_err(|e| e.to_string())?;
    println!(
        "object table: {} row(s) from {} part file(s), {} row(s) left out as unusable",
        objects.len(),
        parts.len(),
        objects.skipped()
    );
    let mut census: BTreeMap<[u8; 3], usize> = BTreeMap::new();
    for row in objects.iter() {
        let [a, b, c, _] = row.type_ids;
        *census.entry([a, b, c]).or_default() += 1;
    }
    println!("rows by their first three type ids:");
    for ([a, b, c], n) in census {
        println!("  {a}/{b}/{c}: {n}");
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
struct LoginArgs {
    addr: String,
    user: String,
    character: Option<String>,
    register: bool,
    stay: Duration,
    timeout: Duration,
    /// An offset to walk by, east-west then north-south.
    walk: Option<(f32, f32)>,
    /// The player's Media.pk2, for the tables the spawn messages need.
    media: Option<String>,
    /// The name of the monsters to fight, or `any`.
    hunt: Option<String>,
    /// Whether to pick up what lies on the ground.
    loot: bool,
    /// The percentage of health or mana under which to drink a potion.
    potions: Option<u32>,
    /// The skills to hunt with, each with its reuse time when given.
    skills: Vec<(i64, Option<Duration>)>,
    /// The skills to learn on arrival.
    learn: Vec<i64>,
    /// The skills whose buffs to keep on the character.
    buffs: Vec<i64>,
    /// The area to hunt in: the centre's x and z, and the radius.
    area: Option<(f32, f32, f32)>,
    /// Whether to leave every item but gold.
    loot_gold_only: bool,
    /// The ids of items to leave lying.
    loot_skip: Vec<i64>,
}

/// Reads `--area`'s value: the centre's x and z, and the radius.
fn area_arg(text: &str) -> Result<(f32, f32, f32), String> {
    let bad = || format!("--area takes X,Z,RADIUS, not '{text}'");
    let parts: Vec<f32> = text
        .split(',')
        .map(|part| part.trim().parse::<f32>())
        .collect::<Result<_, _>>()
        .map_err(|_| bad())?;
    match parts[..] {
        [x, z, radius] if x.is_finite() && z.is_finite() && radius.is_finite() && radius > 0.0 => {
            Ok((x, z, radius))
        }
        _ => Err(bad()),
    }
}

/// Reads `--skill`'s value: an id, or an id and its reuse time in seconds.
fn skill_arg(text: &str) -> Result<(i64, Option<Duration>), String> {
    let bad = || format!("--skill takes ID or ID:SECONDS, not '{text}'");
    let (id, reuse) = match text.split_once(':') {
        Some((id, seconds)) => {
            let seconds: f32 = seconds.parse().map_err(|_| bad())?;
            if !seconds.is_finite() || seconds <= 0.0 || seconds > 86_400.0 {
                return Err(bad());
            }
            (id, Some(Duration::from_secs_f32(seconds)))
        }
        None => (text, None),
    };
    let id: i64 = id.parse().map_err(|_| bad())?;
    if id <= 0 {
        return Err(bad());
    }
    Ok((id, reuse))
}

/// Where `login --walk` is in its walk.
enum WalkStep {
    /// The walk has not been asked for yet.
    Ask,
    /// Asked; the server has not said it took the walk.
    AwaitLeg,
    /// The server is walking the character.
    Walking,
    /// A stop was asked for; its answer is awaited until this time.
    AwaitStop(Duration),
}

fn offset(flag: &str, text: &str) -> Result<(f32, f32), String> {
    let bad = || format!("{flag} takes two numbers as DX,DZ, not '{text}'");
    let (dx, dz) = text.split_once(',').ok_or_else(bad)?;
    let dx: f32 = dx.trim().parse().map_err(|_| bad())?;
    let dz: f32 = dz.trim().parse().map_err(|_| bad())?;
    if !dx.is_finite() || !dz.is_finite() {
        return Err(bad());
    }
    Ok((dx, dz))
}

impl LoginArgs {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut addr = "127.0.0.1:15779".to_owned();
        let mut user = None;
        let mut character = None;
        let mut register = false;
        let mut stay = Duration::from_secs(10);
        let mut timeout = Duration::from_secs(10);
        let mut walk = None;
        let mut media = None;
        let mut hunt = None;
        let mut loot = false;
        let mut potions = None;
        let mut skills = Vec::new();
        let mut learn = Vec::new();
        let mut buffs = Vec::new();
        let mut area = None;
        let mut loot_gold_only = false;
        let mut loot_skip = Vec::new();

        let mut it = args.iter();
        while let Some(flag) = it.next() {
            let mut value = || {
                it.next()
                    .cloned()
                    .ok_or_else(|| format!("{flag} needs a value"))
            };
            match flag.as_str() {
                "--addr" => addr = value()?,
                "--user" => user = Some(value()?),
                "--character" => character = Some(value()?),
                "--register" => register = true,
                "--stay" => stay = seconds(flag, &value()?)?,
                "--timeout" => timeout = seconds(flag, &value()?)?,
                "--walk" => walk = Some(offset(flag, &value()?)?),
                "--media" => media = Some(value()?),
                "--hunt" => hunt = Some(value()?),
                "--loot" => loot = true,
                "--loot-gold-only" => {
                    loot = true;
                    loot_gold_only = true;
                }
                "--loot-skip" => {
                    let text = value()?;
                    loot_skip.push(
                        text.parse()
                            .ok()
                            .filter(|id| *id > 0)
                            .ok_or_else(|| format!("--loot-skip takes an item id, not '{text}'"))?,
                    );
                }
                "--area" => area = Some(area_arg(&value()?)?),
                "--skill" => skills.push(skill_arg(&value()?)?),
                "--learn" | "--buff" => {
                    let text = value()?;
                    let id = text
                        .parse()
                        .ok()
                        .filter(|id| *id > 0)
                        .ok_or_else(|| format!("{flag} takes a skill id, not '{text}'"))?;
                    if flag == "--learn" {
                        learn.push(id);
                    } else {
                        buffs.push(id);
                    }
                }
                "--potions" => {
                    let text = value()?;
                    let percent: u32 = text
                        .parse()
                        .ok()
                        .filter(|p| (1..=100).contains(p))
                        .ok_or_else(|| {
                            format!("--potions takes a percentage from 1 to 100, not '{text}'")
                        })?;
                    potions = Some(percent);
                }
                "--password" => {
                    return Err(format!(
                        "the password is not taken from the command line; set {PASSWORD_VAR} or type it on standard input"
                    ));
                }
                other => return Err(format!("unknown option '{other}'")),
            }
        }
        let user = user.ok_or("login needs --user")?;
        if timeout.is_zero() {
            return Err("--timeout must be at least 1".to_owned());
        }
        if walk.is_some() && character.is_none() {
            return Err("--walk needs --character".to_owned());
        }
        Ok(LoginArgs {
            addr,
            user,
            character,
            register,
            stay,
            timeout,
            walk,
            media,
            hunt,
            loot,
            potions,
            skills,
            learn,
            buffs,
            area,
            loot_gold_only,
            loot_skip,
        })
    }
}

fn seconds(flag: &str, text: &str) -> Result<Duration, String> {
    text.parse::<u64>()
        .map(Duration::from_secs)
        .map_err(|_| format!("{flag} takes a whole number of seconds, not '{text}'"))
}

fn read_password() -> Result<String, String> {
    if let Ok(password) = env::var(PASSWORD_VAR) {
        return Ok(password);
    }
    let mut line = String::new();
    io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("reading the password: {e}"))?;
    let password = line.trim_end_matches(['\r', '\n']).to_owned();
    if password.is_empty() {
        return Err(format!(
            "no password: set {PASSWORD_VAR} or type it on standard input"
        ));
    }
    Ok(password)
}

fn run_login(args: &LoginArgs) -> Result<(), String> {
    let password = read_password()?;
    if args.area.is_some() && args.hunt.is_none() {
        return Err("--area needs --hunt: it is the area to hunt in".to_owned());
    }
    if !args.loot_skip.is_empty() && !args.loot {
        return Err("--loot-skip needs --loot".to_owned());
    }
    if !args.skills.is_empty() && args.hunt.is_none() {
        return Err("--skill needs --hunt: a skill is used on the monster being fought".to_owned());
    }
    if args.potions.is_some() && args.media.is_none() {
        return Err(
            "--potions needs --media: the game's item table says which items are potions"
                .to_owned(),
        );
    }
    let mut potion_ids = None;
    // What the game files say of the skills named: reuse time and mana.
    let mut skill_facts: BTreeMap<i64, (Option<Duration>, u32)> = BTreeMap::new();
    let tables = match &args.media {
        Some(media) => {
            let tables = Tables::load(media)?;
            if let Some(why) = &tables.skills_problem {
                println!("the skill table was not read: {why}");
            }
            println!(
                "read {} object row(s) and {} item row(s) from your game files",
                tables.objects.len(),
                tables.items.len()
            );
            if let Some(skills) = &tables.skills {
                let named = args.skills.iter().map(|(id, _)| id).chain(&args.buffs);
                for id in named {
                    let row = u32::try_from(*id).ok().and_then(|id| skills.get(id));
                    match row {
                        Some(row) => {
                            println!(
                                "skill {id} is {} in your game files: reuse {:.1} s, {} mana",
                                row.code_name,
                                f64::from(row.reuse_ms) / 1000.0,
                                row.mana
                            );
                            let reuse = (row.reuse_ms > 0)
                                .then(|| Duration::from_millis(u64::from(row.reuse_ms)));
                            skill_facts.insert(*id, (reuse, row.mana));
                        }
                        None => println!("skill {id} is not in your game files"),
                    }
                }
            }
            if args.potions.is_some() {
                let (hp, mp) = tables.potions();
                println!(
                    "your game files name {} item(s) that restore health and {} that restore mana",
                    hp.len(),
                    mp.len()
                );
                potion_ids = Some((hp, mp));
            }
            Some(tables)
        }
        None => None,
    };
    let fail = |e: ClientError| e.to_string();

    let mut session = Session::connect(args.addr.as_str(), args.timeout).map_err(fail)?;
    println!("connected to {}", args.addr);
    if args.register {
        session.register(&args.user, &password).map_err(fail)?;
        println!("account '{}' created", args.user);
    }
    session.login(&args.user, &password).map_err(fail)?;
    println!("logged in as '{}'", args.user);
    println!("{}", session.declared().words());

    let Some(character) = &args.character else {
        let characters = session.characters().map_err(fail)?;
        if characters.is_empty() {
            println!("the account has no characters");
        }
        for c in &characters {
            let deleting = match c.deleting_minutes_left {
                Some(minutes) => format!(", deletion in {minutes} min"),
                None => String::new(),
            };
            println!(
                "  {} (level {}, HP {}, MP {}{deleting})",
                c.name, c.level, c.hp, c.mp
            );
        }
        return Ok(());
    };

    let mut link = session.enter_world(character).map_err(fail)?;
    if let Some(tables) = tables {
        link.set_ref_types(Box::new(tables));
    }
    let entered = link.entered().clone();
    println!(
        "'{character}' is in zone '{}' at {:.1}, {:.1}, {:.1} (frame '{}'), HP {}/{}",
        entered.zone,
        entered.x,
        entered.y,
        entered.z,
        entered.frame_region,
        entered.hp,
        entered.max_hp
    );

    let mut bot = Bot::new(link);
    for skill in &args.learn {
        bot.link_mut()
            .act(Action::LearnSkill { skill: *skill })
            .map_err(|e| e.to_string())?;
        println!("asked to learn skill {skill}");
    }
    // Whether the bot acts by itself.
    let acting =
        args.hunt.is_some() || args.loot || args.potions.is_some() || !args.buffs.is_empty();
    if !args.buffs.is_empty() {
        let mut buffs = Buffs::new();
        for id in &args.buffs {
            buffs = buffs.with_skill(*id);
            if let Some((_, mana)) = skill_facts.get(id) {
                buffs = buffs.skill_mana(*id, *mana);
            }
        }
        bot.add_behaviour(Box::new(buffs));
    }
    if let Some(name) = &args.hunt {
        let mut hunt = if name.eq_ignore_ascii_case("any") {
            Hunt::any()
        } else {
            Hunt::named(name)
        };
        for (id, reuse) in &args.skills {
            let facts = skill_facts.get(id);
            // A reuse time given on the command line goes before the files'.
            hunt = hunt.with_skill(*id, reuse.or(facts.and_then(|f| f.0)));
            if let Some((_, mana)) = facts {
                hunt = hunt.skill_mana(*id, *mana);
            }
        }
        if let Some((x, z, radius)) = args.area {
            hunt = hunt.within(Position { x, y: 0.0, z }, radius);
        }
        bot.add_behaviour(Box::new(hunt));
    }
    if args.loot {
        let mut loot = Loot::new().skipping(args.loot_skip.iter().copied());
        if args.loot_gold_only {
            loot = loot.gold_only();
        }
        bot.add_behaviour(Box::new(loot));
    }
    if let (Some(percent), Some((hp, mp))) = (args.potions, potion_ids) {
        bot.add_behaviour(Box::new(
            Protect::new(percent, percent)
                .with_hp_items(hp)
                .with_mp_items(mp),
        ));
    }
    if acting {
        bot.add_behaviour(Box::new(Narrator::default()));
        // With a walk, the bot starts once the server has taken it.
        if args.walk.is_none() {
            bot.start();
        }
    }
    let start = Instant::now();
    let mut announced_id = false;
    let mut in_view: BTreeSet<EntityId> = BTreeSet::new();
    // The walk's steps: ask once the server has named the character, report
    // the leg the server took, and at the end of the stay ask to stop, which
    // makes the server say where it has the character.
    let mut walk = args.walk.map(|offset| (offset, WalkStep::Ask));
    // After the stop request, how long to wait for the server's answer.
    let grace = Duration::from_secs(3);
    loop {
        let elapsed = start.elapsed();
        let report = bot.step(elapsed).map_err(|e| e.to_string())?;
        for (behaviour, action) in &report.sent {
            println!("{behaviour}: {}", action_words(action));
        }
        let now: BTreeSet<EntityId> = bot.world().entities().map(|e| e.id).collect();
        for id in now.difference(&in_view) {
            if let Some(e) = bot.world().entity(*id) {
                let name = e
                    .name
                    .as_deref()
                    .map_or(String::new(), |n| format!(" '{n}'"));
                let hp = e
                    .health
                    .map_or(String::new(), |h| format!(", HP {}/{}", h.current, h.max));
                let item = e.item.map_or(String::new(), |i| {
                    let owner = i
                        .owner
                        .map_or(String::new(), |o| format!(", reserved for {o}"));
                    if i.gold {
                        format!(", {} gold{owner}", i.quantity)
                    } else {
                        format!(", {} of item {}{owner}", i.quantity, i.item_id)
                    }
                });
                let going = e.destination.map_or(String::new(), |to| {
                    format!(", walking to {:.1}, {:.1}, {:.1}", to.x, to.y, to.z)
                });
                println!(
                    "in view: {}{name} ({}) at {:.1}, {:.1}, {:.1}{hp}{item}{going}",
                    kind_word(e.kind),
                    id_words(*id),
                    e.position.x,
                    e.position.y,
                    e.position.z
                );
            }
        }
        for id in in_view.difference(&now) {
            println!("out of view: {}", id_words(*id));
        }
        in_view = now;
        if !announced_id {
            if let Some(me) = bot.world().me() {
                println!("the server names the character {}", me.raw);
                announced_id = true;
            }
        }
        if bot.link().closed() {
            println!("the server closed the connection");
            break;
        }
        match &mut walk {
            None => {
                if elapsed >= args.stay {
                    break;
                }
            }
            Some(((dx, dz), step)) => match step {
                WalkStep::Ask => {
                    if let (true, Some(here)) = (announced_id, bot.world().position()) {
                        let to = Position {
                            x: here.x + *dx,
                            y: here.y,
                            z: here.z + *dz,
                        };
                        bot.link_mut()
                            .act(Action::MoveTo(to))
                            .map_err(|e| e.to_string())?;
                        println!("asked to walk to {:.1}, {:.1}, {:.1}", to.x, to.y, to.z);
                        *step = WalkStep::AwaitLeg;
                    } else if elapsed >= args.stay {
                        return Err(
                            "the server never named the character, so no walk was asked".to_owned()
                        );
                    }
                }
                WalkStep::AwaitLeg => {
                    if let (Some(from), Some(to)) =
                        (bot.world().position(), bot.world().destination())
                    {
                        println!(
                            "the server took the walk: from {:.1}, {:.1}, {:.1} to {:.1}, {:.1}, {:.1}",
                            from.x, from.y, from.z, to.x, to.y, to.z
                        );
                        *step = WalkStep::Walking;
                        if acting {
                            bot.start();
                        }
                    } else if elapsed >= args.stay {
                        return Err("the server did not take the walk (it answers a refused walk with nothing)".to_owned());
                    }
                }
                // The bot takes the walk over: the stay just ends.
                WalkStep::Walking if acting => {
                    if elapsed >= args.stay {
                        break;
                    }
                }
                WalkStep::Walking => {
                    if bot.world().destination().is_none() {
                        // A stop nobody asked for: the walk ended early.
                        if let Some(at) = bot.world().position() {
                            println!(
                                "the server stopped the character at {:.1}, {:.1}, {:.1}",
                                at.x, at.y, at.z
                            );
                        }
                        break;
                    }
                    if elapsed >= args.stay {
                        bot.link_mut()
                            .act(Action::Stop)
                            .map_err(|e| e.to_string())?;
                        *step = WalkStep::AwaitStop(elapsed + grace);
                    }
                }
                WalkStep::AwaitStop(deadline) => {
                    if bot.world().destination().is_none() {
                        if let Some(at) = bot.world().position() {
                            println!(
                                "asked to stop after {:.1} s: the server has the character at {:.1}, {:.1}, {:.1}",
                                elapsed.as_secs_f32(),
                                at.x,
                                at.y,
                                at.z
                            );
                        }
                        break;
                    }
                    if elapsed >= *deadline {
                        return Err("the server did not answer the stop request".to_owned());
                    }
                }
            },
        }
        thread::sleep(Duration::from_millis(20));
    }

    if let (Some(level), Some(gold)) = (bot.world().level(), bot.world().gold()) {
        println!("at the end: level {level}, {gold} gold");
    }
    for (slot, stack) in bot.world().inventory() {
        println!(
            "  bag slot {slot}: {} of item {}",
            stack.quantity, stack.item_id
        );
    }
    let mut census: BTreeMap<&'static str, (usize, usize)> = BTreeMap::new();
    for e in bot.world().entities() {
        let (all, walking) = census.entry(kind_word(e.kind)).or_default();
        *all += 1;
        *walking += usize::from(e.destination.is_some());
    }
    for (kind, (all, walking)) in &census {
        println!("in view at the end: {all} {kind}(s), {walking} of them last reported on a leg");
    }
    if let Some(e) = bot.world().entities().find(|e| e.destination.is_some()) {
        let to = e.destination.unwrap_or(e.position);
        let speed = e
            .speed
            .map_or(String::new(), |s| format!(" at speed {s:.1}"));
        println!(
            "  for one: {} set out from {:.1}, {:.1} to {:.1}, {:.1}{speed}",
            id_words(e.id),
            e.position.x,
            e.position.z,
            to.x,
            to.z
        );
    }
    for problem in bot.link().spawn_problems() {
        println!("a spawn message was not read: {problem}");
    }
    let unhandled = bot.link().unhandled();
    let total: u64 = unhandled.values().sum();
    println!(
        "stayed {:.1} s; {total} message(s) of {} kind(s) arrived that this build does not read yet",
        start.elapsed().as_secs_f32(),
        unhandled.len()
    );
    for (opcode, count) in unhandled {
        println!("  0x{opcode:04x}  x{count}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_version_line_names_the_version_and_the_platform() {
        let line = version_line();
        assert!(line.starts_with(&format!("obot {VERSION} (")));
        assert!(line.contains(env::consts::ARCH));
    }

    #[test]
    fn reads_an_area() {
        assert_eq!(area_arg("-200,-880,150"), Ok((-200.0, -880.0, 150.0)));
        assert_eq!(area_arg("1.5, 2, 3"), Ok((1.5, 2.0, 3.0)));
        for bad in ["", "1,2", "1,2,3,4", "1,2,0", "1,2,-3", "a,2,3", "1,2,inf"] {
            assert!(area_arg(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_a_skill_with_and_without_its_reuse_time() {
        assert_eq!(skill_arg("31"), Ok((31, None)));
        assert_eq!(
            skill_arg("31:2.5"),
            Ok((31, Some(Duration::from_millis(2500))))
        );
        for bad in [
            "", "x", "0", "-3", "31:", "31:0", "31:-1", "31:x", "31:inf", ":4",
        ] {
            assert!(skill_arg(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_usage_says_what_the_build_cannot_do() {
        assert!(usage().contains("performs no\nother action yet"));
    }

    #[test]
    fn login_takes_its_defaults() {
        let parsed = LoginArgs::parse(&args(&["--user", "ann"])).unwrap();
        assert_eq!(
            parsed,
            LoginArgs {
                addr: "127.0.0.1:15779".to_owned(),
                user: "ann".to_owned(),
                character: None,
                register: false,
                stay: Duration::from_secs(10),
                timeout: Duration::from_secs(10),
                walk: None,
                media: None,
                hunt: None,
                loot: false,
                potions: None,
                skills: vec![],
                learn: vec![],
                buffs: vec![],
                area: None,
                loot_gold_only: false,
                loot_skip: vec![],
            }
        );
    }

    #[test]
    fn walk_takes_an_offset_and_needs_a_character() {
        let parsed = LoginArgs::parse(&args(&[
            "--user",
            "ann",
            "--character",
            "Bo",
            "--walk",
            "40,-12.5",
        ]))
        .unwrap();
        assert_eq!(parsed.walk, Some((40.0, -12.5)));
        assert!(LoginArgs::parse(&args(&["--user", "ann", "--walk", "40,0"])).is_err());
        for bad in ["40", "a,b", "1,2,3", "inf,0", "NaN,1"] {
            assert!(
                LoginArgs::parse(&args(&[
                    "--user",
                    "ann",
                    "--character",
                    "Bo",
                    "--walk",
                    bad
                ]))
                .is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn login_reads_every_option() {
        let parsed = LoginArgs::parse(&args(&[
            "--addr",
            "example.test:1",
            "--user",
            "ann",
            "--character",
            "Bo",
            "--register",
            "--stay",
            "3",
            "--timeout",
            "4",
        ]))
        .unwrap();
        assert_eq!(parsed.addr, "example.test:1");
        assert_eq!(parsed.character.as_deref(), Some("Bo"));
        assert!(parsed.register);
        assert_eq!(parsed.stay, Duration::from_secs(3));
        assert_eq!(parsed.timeout, Duration::from_secs(4));
    }

    #[test]
    fn login_refuses_what_it_cannot_use() {
        assert!(LoginArgs::parse(&args(&[])).is_err());
        assert!(LoginArgs::parse(&args(&["--user"])).is_err());
        assert!(LoginArgs::parse(&args(&["--user", "ann", "--stay", "soon"])).is_err());
        assert!(LoginArgs::parse(&args(&["--user", "ann", "--timeout", "0"])).is_err());
        assert!(LoginArgs::parse(&args(&["--user", "ann", "--bogus"])).is_err());
        let err = LoginArgs::parse(&args(&["--user", "ann", "--password", "x"])).unwrap_err();
        assert!(err.contains("not taken from the command line"));
    }
}
