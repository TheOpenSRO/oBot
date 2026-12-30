//! A profile: everything a bot run is set up from, as a TOML file.
//!
//! ```toml
//! [server]
//! addr = "127.0.0.1:15779"   # the default
//! user = "account"
//! character = "Name"
//!
//! [game]
//! media = "/path/to/Media.pk2"
//! data = "/path/to/Data.pk2"    # the map, for finding ways
//! map = "/path/to/Map.pk2"      # its list of the map's objects
//!
//! [session]
//! relog = true               # log in again when the connection ends
//! relog_delay_seconds = 5.0  # how long to wait before it
//!
//! [hunt]
//! monsters = "any"           # the default; or one monster's name
//! area = { x = -200.0, z = -880.0, radius = 250.0 }
//! skills = [{ id = 3 }, { id = 41, reuse_seconds = 4.0 }]
//!
//! [buffs]
//! skills = [113]
//!
//! [loot]
//! gold_only = false
//! skip = [4]
//!
//! [potions]
//! health_below = 70
//! mana_below = 30
//!
//! [town]
//! npc = "Name"               # walk to this NPC before trading
//! repair = true
//! stock = [{ item = 4, at_least = 5, up_to = 50 }]
//! sell = [900, 901]
//! max_stacks = 40            # also go when the bag holds this many stacks
//! worn_below = 20            # also go when a worn item has under 20 % left
//!
//! [revive]
//! at_present_point = false   # the default: at the return point
//!
//! [route]
//! points = [[0.0, 0.0], [150.0, -300.0], [-200.0, -880.0]]   # x, z
//!
//! [party]
//! accept = "friends"         # whose invitations: nobody, friends, everybody
//! friends = ["Ann"]
//! invite = ["Bob"]           # players to invite when they are near
//! exp_share = true           # the kind of party to form
//! item_share = false
//! anyone_invites = false
//!
//! [pets]
//! call = [9001, 9002]        # the items whose pets to call out
//! attack = true              # the fighting pet attacks what the character attacks
//! fetch = true               # the picking pet fetches what lies on the ground
//!
//! [[plugin]]                 # once for each plugin
//! wasm = "whereami.wasm"     # a plugin compiled to WebAssembly
//! name = "whereami"          # another name than its own (optional)
//! priority = 5               # another priority than its own (optional)
//!
//! [[plugin]]
//! run = ["python3", "whereami.py"]   # a plugin that is a program
//! ```
//!
//! Only `[server]` is needed. A profile holds no password: a key that is
//! not one of these is refused, and the refusal does not repeat the file's
//! text.

use serde::Deserialize;

/// A JSON value as TOML; None for null. See [`Profile::text_of`].
fn toml_of(value: &serde_json::Value) -> Result<Option<toml::Value>, String> {
    use serde_json::Value as J;
    Ok(Some(match value {
        J::Null => return Ok(None),
        J::Bool(b) => toml::Value::Boolean(*b),
        J::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => toml::Value::Integer(i),
            // Whole and within what a float holds exactly.
            (None, Some(f)) if f.fract() == 0.0 && f.abs() < 9.0e15 => {
                toml::Value::Integer(f as i64)
            }
            (None, Some(f)) if f.is_finite() => toml::Value::Float(f),
            _ => {
                return Err(format!(
                    "the profile: {n} is not a number a profile can hold"
                ))
            }
        },
        J::String(s) => toml::Value::String(s.clone()),
        J::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                out.extend(toml_of(item)?);
            }
            toml::Value::Array(out)
        }
        J::Object(keys) => {
            let mut out = toml::Table::new();
            for (key, item) in keys {
                if let Some(item) = toml_of(item)? {
                    out.insert(key.clone(), item);
                }
            }
            toml::Value::Table(out)
        }
    }))
}

/// The address a profile without one connects to: OpenSRO's default.
pub const DEFAULT_ADDR: &str = "127.0.0.1:15779";

fn default_addr() -> String {
    DEFAULT_ADDR.to_owned()
}

fn any() -> String {
    "any".to_owned()
}

/// A profile. See the module text.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Where and as whom to play.
    pub server: Server,
    /// The player's own game files.
    #[serde(default)]
    pub game: Game,
    /// What the program does around the connection: logging in again
    /// when the game is lost.
    #[serde(default)]
    pub session: SessionProfile,
    /// Hunting; absent for none.
    pub hunt: Option<HuntProfile>,
    /// The buffs to keep up.
    #[serde(default)]
    pub buffs: BuffsProfile,
    /// Picking up; absent for none.
    pub loot: Option<LootProfile>,
    /// Potions; absent for none.
    pub potions: Option<PotionsProfile>,
    /// Going to town; absent for none.
    pub town: Option<TownProfile>,
    /// Coming back from death; absent for none.
    pub revive: Option<ReviveProfile>,
    /// The way from where the game puts the character to where it should
    /// be; absent for none.
    pub route: Option<RouteProfile>,
    /// Party keeping; without it invitations are left unanswered.
    pub party: Option<PartyProfile>,
    /// Pets.
    pub pets: Option<PetsProfile>,
    /// Going where the bot is told to.
    #[serde(default)]
    pub travel: TravelProfile,
    /// A script the bot runs, step by step.
    pub script: Option<ScriptProfile>,
    /// What is told at once; absent for every kind.
    pub alerts: Option<AlertsProfile>,
    /// Plugins, in the order they are added to the bot.
    #[serde(default, rename = "plugin")]
    pub plugins: Vec<PluginProfile>,
    /// Playing through a running OpenSRO client's bot bridge; absent for
    /// playing with no client.
    pub bridge: Option<BridgeProfile>,
}

/// The bot bridge of a running OpenSRO client on this machine.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BridgeProfile {
    /// The client's token file, `bot_bridge.token` in its user folder.
    pub token: String,
    /// Where the client listens.
    #[serde(default = "default_bridge_addr")]
    pub addr: String,
}

fn default_bridge_addr() -> String {
    format!("127.0.0.1:{}", obot_link_clientless::bridge::DEFAULT_PORT)
}

/// What the program does around the connection itself.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionProfile {
    /// Log in again after the connection ends, or after a login that
    /// fails, instead of ending the program.
    #[serde(default)]
    pub relog: bool,
    /// Seconds to wait before logging in again.
    #[serde(default = "default_relog_delay")]
    pub relog_delay_seconds: f32,
}

fn default_relog_delay() -> f32 {
    5.0
}

impl Default for SessionProfile {
    fn default() -> Self {
        SessionProfile {
            relog: false,
            relog_delay_seconds: default_relog_delay(),
        }
    }
}

/// Where and as whom to play.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    /// The server's address.
    #[serde(default = "default_addr")]
    pub addr: String,
    /// The account. Not needed with `[bridge]`: the client is logged in.
    #[serde(default)]
    pub user: String,
    /// The character to enter the world as.
    pub character: String,
    /// The file that holds this installation's device token
    /// ([`crate::device`]). It is made when it does not exist. Without
    /// the key the bot tells the server no device id.
    pub device: Option<String>,
}

/// The player's own game files.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Game {
    /// The path of `Media.pk2`.
    pub media: Option<String>,
    /// The path of `Data.pk2`, which holds the map: with it the bot
    /// finds its ways.
    pub data: Option<String>,
    /// The path of `Map.pk2`, which lists the map's objects. Without it
    /// the list inside `Data.pk2` is used.
    pub map: Option<String>,
    /// The packs that lie over them, of which a later one goes before an
    /// earlier one, as in OpenSRO's client: each a `.pk3`, `.zip` or
    /// `.pk2`, or a folder of loose files.
    #[serde(default)]
    pub packs: Vec<String>,
}

/// Hunting.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HuntProfile {
    /// One monster's name, several separated by commas, or `any`.
    #[serde(default = "any")]
    pub monsters: String,
    /// Names of monsters to leave alone.
    #[serde(default)]
    pub skip: Vec<String>,
    /// Ranks of monsters to leave alone: "champion", "unique", "giant",
    /// "titan", "elite".
    #[serde(default)]
    pub skip_ranks: Vec<String>,
    /// Names of monsters to hunt before the others.
    #[serde(default)]
    pub prefer: Vec<String>,
    /// Within a name preference, favor monsters of these ranks.
    #[serde(default)]
    pub prefer_ranks: Vec<String>,
    /// Switch from a stronger monster to a weaker one that strikes us.
    #[serde(default)]
    pub lower_first: bool,
    /// Prefer monsters seen hitting a member of our party.
    #[serde(default)]
    pub protect_party: bool,
    /// With protection on, wait for attacks on this member only.
    pub protect_name: Option<String>,
    /// The area to stay in.
    pub area: Option<Area>,
    /// The skills to use, the preferred first.
    #[serde(default)]
    pub skills: Vec<SkillUse>,
    /// Go berserk whenever the gauge is full in a fight.
    #[serde(default)]
    pub berserk: bool,
    /// Leave alone a monster another player is fighting.
    #[serde(default = "yes")]
    pub leave_taken: bool,
    /// After this many minutes, read a return scroll and hunt no more.
    pub return_after_minutes: Option<u32>,
    /// Hunting areas by name, each for a range of levels or for its name
    /// only.
    #[serde(default)]
    pub areas: Vec<NamedAreaProfile>,
}

/// A hunting area by name: a circle as the game's minimap shows it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedAreaProfile {
    /// Its name.
    pub name: String,
    /// Its centre's X, as the minimap shows it.
    pub x: f32,
    /// Its centre's Y, as the minimap shows it.
    pub y: f32,
    /// Its radius, in the minimap's units.
    pub radius: f32,
    /// Optional extra pickup circle about the centre, in minimap units.
    #[serde(default)]
    pub pick_radius: Option<f32>,
    /// Optional attack boundary made of minimap X/Y pairs in order.
    pub polygon: Option<Vec<[f32; 2]>>,
    /// False keeps the points while using the circular attack area.
    pub use_polygon: Option<bool>,
    /// The levels it is for, lowest and highest.
    #[serde(default)]
    pub levels: Option<[u32; 2]>,
}

/// An area on the ground: a circle, given either in the map's own units
/// (`x` and `z`, in the frame the server names) or as the game's minimap
/// shows it (`x` and `y`, the radius in the minimap's units, a tenth of the
/// map's).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Area {
    /// Restrict this local circle to this dungeon region.
    #[serde(default)]
    pub dungeon: Option<u16>,
    /// The centre's x: the map's, or with `y` the minimap's X.
    pub x: f32,
    /// The centre's z, in the map's own units.
    #[serde(default)]
    pub z: Option<f32>,
    /// The centre's Y as the game's minimap shows it.
    #[serde(default)]
    pub y: Option<f32>,
    /// The radius.
    pub radius: f32,
}

/// One skill to hunt with.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillUse {
    /// One monster rank, or absent for the general list.
    pub rank: Option<String>,
    /// The skill's id in the game's skill table.
    pub id: Option<i64>,
    /// Or its name, as the game shows it or as its code name: every level
    /// of it, the one the character knows used.
    pub name: Option<String>,
    /// Its reuse time, to go before the one in the game files.
    pub reuse_seconds: Option<f32>,
}

/// A skill, by its id or by its name.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum SkillRef {
    /// Its id in the game's skill table.
    Id(i64),
    /// Its name, as the game shows it or as its code name.
    Name(String),
}

/// An item, by its id in the game's item table or by its name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum ItemRef {
    /// Its id in the game's item table.
    Id(i64),
    /// Its name, as the game shows it or as its code name.
    Name(String),
}

/// The buffs to keep up.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct BuffsProfile {
    /// The skills whose buffs to keep on the character, by id or name.
    #[serde(default)]
    pub skills: Vec<SkillRef>,
    /// Buffs cast only while one of their conditions holds, such as a
    /// healing skill when health is low.
    #[serde(default)]
    pub emergency: Vec<EmergencyBuffProfile>,
}

/// A buff to cast only while one of its conditions holds.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmergencyBuffProfile {
    /// The skill, by id or name.
    pub skill: SkillRef,
    /// Cast when the character's health is under this percentage of its
    /// most.
    pub health_below: Option<u32>,
    /// Cast when the character's mana is under this percentage of its most.
    pub mana_below: Option<u32>,
    /// Cast when this many monsters have struck the character of late.
    pub attackers: Option<u32>,
}

/// Picking up.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct LootProfile {
    /// Maximum ground distance from the character in minimap units.
    pub radius: Option<f32>,
    /// Take gold and leave every item.
    #[serde(default)]
    pub gold_only: bool,
    /// Items to leave lying, by id or by name.
    #[serde(default)]
    pub skip: Vec<ItemRef>,
    /// Kinds of item to leave lying: "equipment", "potions",
    /// "return_scrolls", "other".
    #[serde(default)]
    pub leave: Vec<String>,
    /// Leave equipment under this degree.
    pub degree_at_least: Option<u32>,
    /// Leave equipment of a rarity under this, in OpenSRO's item rarities:
    /// 0 normal, 2 Seal, 3 set, 6 Seal set.
    pub rarity_at_least: Option<u8>,
    /// Pick up a Seal item whatever `leave` and `degree_at_least` say.
    #[serde(default = "yes")]
    pub seals: bool,
    /// Who picks up: "both" (the default), or "pet": the picking pet
    /// alone while it is out, the character when it is not.
    #[serde(default = "both")]
    pub by: String,
}

fn yes() -> bool {
    true
}

/// Normal is a selectable target class, separate from the general skill list.
pub(crate) fn target_ranks(name: &str) -> Option<&'static [u8]> {
    if name == "normal" {
        Some(&[0])
    } else {
        rank_numbers(name)
    }
}

/// The ranks a name in a skill list stands for, as OpenSRO's server
/// numbers them (`combat.Monster.Rarity`).
pub fn rank_numbers(name: &str) -> Option<&'static [u8]> {
    match name {
        "champion" => Some(&[1]),
        "unique" => Some(&[3, 8]),
        "giant" => Some(&[4]),
        "titan" => Some(&[5]),
        "elite" => Some(&[6]),
        _ => None,
    }
}

fn both() -> String {
    "both".to_owned()
}

/// Potions and pills, for the character and its pets.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct PotionsProfile {
    /// Drink a health potion under this percentage of health; a vigor
    /// potion when none is left.
    pub health_below: Option<u32>,
    /// Drink a mana potion under this percentage of mana; a vigor potion
    /// when none is left.
    pub mana_below: Option<u32>,
    /// Drink a vigor potion under this percentage of health.
    pub vigor_health_below: Option<u32>,
    /// Drink a vigor potion under this percentage of mana.
    pub vigor_mana_below: Option<u32>,
    /// Take a Universal pill against freezing, frostbite, shock, burning,
    /// poison and the zombie state.
    #[serde(default)]
    pub universal_pill: bool,
    /// Take a Purification pill against the other states it ends (sleep,
    /// root, slowness, fear, bleeding, and more; not stun).
    #[serde(default)]
    pub purification_pill: bool,
    /// Give a pet a health potion under this percentage of its health.
    pub pet_health_below: Option<u32>,
    /// Feed a growing pet when its hunger gauge is under this percentage.
    pub pet_hunger_below: Option<u32>,
    /// Bring a dead pet back with a revival potion.
    #[serde(default)]
    pub pet_revival: bool,
}

/// Going to town.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct TownProfile {
    /// The NPC to walk to before trading.
    pub npc: Option<String>,
    /// Have everything repaired at each visit.
    #[serde(default)]
    pub repair: bool,
    /// What to keep in stock. Running short of one starts a visit.
    #[serde(default)]
    pub stock: Vec<StockProfile>,
    /// The items to sell at each visit, by id or by name.
    #[serde(default)]
    pub sell: Vec<ItemRef>,
    /// Also go when the bag holds this many stacks or more.
    pub max_stacks: Option<u32>,
    /// Also go when a worn item has less than this share of its durability
    /// left, in percent.
    pub worn_below: Option<u32>,
}

/// One item to keep in stock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StockProfile {
    /// The item's id in the game's item table.
    pub item: i64,
    /// Fewer than this starts a visit.
    pub at_least: u32,
    /// A visit buys up to this many.
    pub up_to: u32,
}

/// Coming back from death.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ReviveProfile {
    /// Where the character lies, and not at its return point.
    #[serde(default)]
    pub at_present_point: bool,
    /// Read a resurrection scroll first, when the bag holds one.
    #[serde(default)]
    pub scroll: bool,
    /// Lie this many seconds before anything, for another player to
    /// revive the character.
    pub wait_seconds: Option<u32>,
}

/// What is told at once: the character died (`died`), a whisper
/// (`whisper`), a game master spoke (`game_master`), a unique came into view
/// (`unique`), the game was lost (`disconnected`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlertsProfile {
    /// The kinds not told; every other kind is.
    #[serde(default)]
    pub off: Vec<String>,
}

impl Profile {
    /// How long to wait before logging in again, when the profile relogs
    /// after the connection ends; `None` when it does not relog.
    pub fn relog_delay(&self) -> Option<std::time::Duration> {
        self.session
            .relog
            .then(|| std::time::Duration::from_secs_f32(self.session.relog_delay_seconds))
    }

    /// What tells the profile's alerts.
    pub fn alerter(&self) -> obot_core::Alerter {
        let off = self
            .alerts
            .as_ref()
            .map(|a| a.off.as_slice())
            .unwrap_or(&[]);
        obot_core::Alerter::only(
            obot_core::AlertKind::ALL
                .into_iter()
                .filter(|kind| !off.iter().any(|name| name == kind.name())),
        )
    }
}

/// A script the bot runs, step by step.
///
/// One command a line: `walk X Y`, `wait SECONDS`, `cast SKILL`,
/// `use ITEM`, `say TEXT`, `stop`. See [`crate::script`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ScriptProfile {
    /// The script's lines, one command each.
    #[serde(default)]
    pub lines: Vec<String>,
    /// A file whose lines are the script's lines, read when the bot is set
    /// up; its path is from where the program runs.
    pub file: Option<String>,
}

/// Going where the bot is told to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TravelProfile {
    /// A town's gate, a ferry or an airship is taken when it is quicker
    /// than walking; from level 21 the game charges its fee. On unless
    /// set false.
    #[serde(default = "yes")]
    pub teleports: bool,
}

impl Default for TravelProfile {
    fn default() -> Self {
        TravelProfile { teleports: true }
    }
}

/// A route to walk after the character was put somewhere.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteProfile {
    /// The points, each an x and a z, in the order they are walked.
    pub points: Vec<Vec<f32>>,
}

/// Party keeping.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartyProfile {
    /// Whose invitations are accepted: `nobody`, `friends` or `everybody`.
    /// The others are declined.
    #[serde(default = "nobody")]
    pub accept: String,
    /// The players `accept = "friends"` means, by name.
    #[serde(default)]
    pub friends: Vec<String>,
    /// The players to invite when they are near, by name.
    #[serde(default)]
    pub invite: Vec<String>,
    /// A party the character forms shares experience.
    #[serde(default)]
    pub exp_share: bool,
    /// A party the character forms shares items.
    #[serde(default)]
    pub item_share: bool,
    /// In a party the character forms any member may invite.
    #[serde(default)]
    pub anyone_invites: bool,
}

/// A plugin.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginProfile {
    /// The file of a plugin compiled to WebAssembly. A plugin has this or
    /// `run`.
    pub wasm: Option<String>,
    /// A plugin that is a program of its own, speaking the API: the
    /// program and its arguments. A program that serves the bot's API
    /// starts it.
    pub run: Option<Vec<String>>,
    /// Another name for the plugin than its own.
    pub name: Option<String>,
    /// Another priority than its own, for a plugin compiled to
    /// WebAssembly.
    pub priority: Option<i32>,
}

impl PluginProfile {
    /// The program of a plugin that is one, and what to call the plugin.
    pub fn program(&self) -> Option<(String, &[String])> {
        let run = self.run.as_deref()?;
        let name = self.name.clone().unwrap_or_else(|| run.join(" "));
        Some((name, run))
    }
}

/// Pets.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PetsProfile {
    /// The ids of the items whose pets are called out.
    #[serde(default)]
    pub call: Vec<i64>,
    /// The fighting pet attacks what the character attacks.
    #[serde(default)]
    pub attack: bool,
    /// The picking pet fetches what lies on the ground, by `[loot]`'s rules
    /// when there is a `[loot]`.
    #[serde(default)]
    pub fetch: bool,
}

fn nobody() -> String {
    "nobody".to_owned()
}

impl Profile {
    /// A profile for the bot inside a client, to start from: it hunts,
    /// picks up and drinks potions, and holds the other sections as
    /// comments. A line that starts with `#` and no space is a setting
    /// turned off, and the text is a good profile with any of them on.
    pub const EMBEDDED_EXAMPLE: &'static str = include_str!("embedded_example.toml");

    /// Reads a profile from a TOML text and checks it.
    pub fn parse(text: &str) -> Result<Profile, String> {
        // The error's own message, without the lines of the file it would
        // print beside it: a file may hold what should not be shown.
        let profile: Profile =
            toml::from_str(text).map_err(|e| format!("the profile: {}", e.message()))?;
        profile.check(true)?;
        Ok(profile)
    }

    /// Reads the profile of the bot inside a client. The client is logged
    /// in and says which character it plays, so such a profile has no
    /// `[server]` and no `[bridge]`; one that has is refused, since it was
    /// written for a program. `media` and `data` are the client's own
    /// `Media.pk2` and `Data.pk2`: they stand for `game.media` and
    /// `game.data` where the profile names none, and the profile is
    /// checked with them.
    pub fn parse_embedded(
        text: &str,
        character: &str,
        media: Option<&str>,
        data: Option<&str>,
    ) -> Result<Profile, String> {
        let mut table: toml::Table =
            toml::from_str(text).map_err(|e| format!("the profile: {}", e.message()))?;
        for section in ["server", "bridge"] {
            if table.contains_key(section) {
                return Err(format!(
                    "the profile: [{section}] is for the obot program; the game's own bot plays the character the game plays"
                ));
            }
        }
        let mut server = toml::Table::new();
        server.insert("character".to_owned(), character.into());
        table.insert("server".to_owned(), server.into());
        let mut profile: Profile = table
            .try_into()
            .map_err(|e: toml::de::Error| format!("the profile: {}", e.message()))?;
        let game = &mut profile.game;
        if game.media.is_none() {
            game.media = media.map(str::to_owned);
        }
        if game.data.is_none() {
            game.data = data.map(str::to_owned);
        }
        profile.check(false)?;
        Ok(profile)
    }

    /// A profile's keys, for a window that edits them: its sections as
    /// one JSON object, with only what the text holds (no default is
    /// added). Only the text's TOML is checked; [`Profile::parse`] and
    /// [`Profile::parse_embedded`] say whether a bot would take it.
    pub fn fields_of(text: &str) -> Result<serde_json::Value, String> {
        let table: toml::Table =
            toml::from_str(text).map_err(|e| format!("the profile: {}", e.message()))?;
        serde_json::to_value(&table).map_err(|e| format!("the profile: {e}"))
    }

    /// The text of a profile from its keys, as [`Profile::fields_of`]
    /// gives them. A key whose value is null is left out. A number with no
    /// fraction is written as a whole number: a window's numbers can all
    /// be fractions, and a key that takes a fraction takes a whole number
    /// too, while a key that takes a whole number takes no fraction.
    /// Comments are not kept.
    pub fn text_of(fields: &serde_json::Value) -> Result<String, String> {
        let serde_json::Value::Object(sections) = fields else {
            return Err("the profile's fields are not an object of sections".to_owned());
        };
        let mut table = toml::Table::new();
        for (key, value) in sections {
            if let Some(value) = toml_of(value)? {
                table.insert(key.clone(), value);
            }
        }
        toml::to_string(&table).map_err(|e| format!("the profile could not be written: {e}"))
    }

    /// `entry`: whether the profile must say how to reach the world.
    fn check(&self, entry: bool) -> Result<(), String> {
        if let Some(alerts) = &self.alerts {
            if let Some(wrong) = alerts
                .off
                .iter()
                .find(|name| obot_core::AlertKind::named(name).is_none())
            {
                let kinds: Vec<&str> = obot_core::AlertKind::ALL.iter().map(|k| k.name()).collect();
                return Err(format!(
                    "the profile: alerts.off names no kind of alert: \"{wrong}\" (the kinds: {})",
                    kinds.join(", ")
                ));
            }
        }
        let named = |what: &str, text: &str| {
            if text.trim().is_empty() {
                Err(format!("the profile: {what} is empty"))
            } else {
                Ok(())
            }
        };
        named("server.addr", &self.server.addr)?;
        match &self.bridge {
            // The client is logged in already.
            Some(bridge) => {
                named("bridge.token", &bridge.token)?;
                named("bridge.addr", &bridge.addr)?;
            }
            None if entry => named("server.user", &self.server.user)?,
            None => {}
        }
        named("server.character", &self.server.character)?;
        if let Some(device) = &self.server.device {
            named("server.device", device)?;
        }
        if let Some(script) = &self.script {
            if script.lines.is_empty() && script.file.is_none() {
                return Err("the profile: [script] needs lines or a file".to_owned());
            }
            if script
                .file
                .as_deref()
                .is_some_and(|file| file.trim().is_empty())
            {
                return Err("the profile: script.file is empty".to_owned());
            }
        }
        let delay = self.session.relog_delay_seconds;
        if !delay.is_finite() || delay < 0.0 {
            return Err(
                "the profile: session.relog_delay_seconds takes zero or more seconds".to_owned(),
            );
        }
        let id = |what: &str, id: i64| {
            if id > 0 {
                Ok(())
            } else {
                Err(format!(
                    "the profile: {what} has the id {id}, which is none"
                ))
            }
        };
        if let Some(hunt) = &self.hunt {
            named("hunt.monsters", &hunt.monsters)?;
            if let Some(name) = &hunt.protect_name {
                named("hunt.protect_name", name)?;
                if name.contains(',') {
                    return Err("the profile: hunt.protect_name takes a single name".into());
                }
            }
            for name in hunt.monsters.split(',') {
                named("a name in hunt.monsters", name)?;
            }
            for name in hunt.skip.iter().chain(&hunt.prefer) {
                named("a name in hunt.skip or hunt.prefer", name)?;
            }
            for (key, ranks) in [
                ("skip_ranks", &hunt.skip_ranks),
                ("prefer_ranks", &hunt.prefer_ranks),
            ] {
                for rank in ranks {
                    if target_ranks(rank).is_none() {
                        return Err(format!("the profile: hunt.{key} takes normal, champion, unique, giant, titan or elite, got {rank}"));
                    }
                }
            }
            if let Some(area) = hunt.area {
                if area
                    .dungeon
                    .is_some_and(|id| id < 0x8000 || area.z.is_none())
                {
                    return Err("hunt.area.dungeon requires a dungeon id and local x,z".into());
                }
                let Some(second) = (match (area.z, area.y) {
                    (Some(z), None) => Some(z),
                    (None, Some(y)) => Some(y),
                    _ => None,
                }) else {
                    return Err("the profile: hunt.area takes z, for the map's own coordinates, or y, for the game's as its minimap shows them: one of the two".to_owned());
                };
                let whole = area.x.is_finite() && second.is_finite() && area.radius.is_finite();
                if !whole || area.radius <= 0.0 {
                    return Err("the profile: hunt.area needs a radius above 0".to_owned());
                }
            }
            for (i, area) in hunt.areas.iter().enumerate() {
                let name = area.name.trim();
                if name.is_empty() {
                    return Err("the profile: an area in hunt.areas needs a name".to_owned());
                }
                if hunt.areas[..i]
                    .iter()
                    .any(|a| a.name.trim().eq_ignore_ascii_case(name))
                {
                    return Err(format!(
                        "the profile: two areas in hunt.areas are named '{name}'"
                    ));
                }
                let whole = area.x.is_finite() && area.y.is_finite() && area.radius.is_finite();
                if !whole || area.radius <= 0.0 {
                    return Err(format!(
                        "the profile: the area '{name}' needs an X, a Y and a radius above 0"
                    ));
                }
                if area
                    .pick_radius
                    .is_some_and(|r| r <= 0.0 || !(r * obot_core::place::GAME_UNIT).is_finite())
                {
                    return Err(
                        "the profile: hunt.areas pick_radius must be finite and positive"
                            .to_owned(),
                    );
                }
                if let Some(points) = &area.polygon {
                    obot_core::polygon::validate(points).map_err(|why| {
                        format!("the profile: hunt.areas polygon for '{name}': {why}")
                    })?;
                } else if area.use_polygon == Some(true) {
                    return Err(format!(
                        "the profile: hunt.areas polygon for '{name}' needs points"
                    ));
                }
                if area.levels.is_some_and(|[low, high]| low > high) {
                    return Err(format!(
                        "the profile: the area '{name}' has its levels the wrong way round"
                    ));
                }
            }
            for skill in &hunt.skills {
                if skill
                    .rank
                    .as_deref()
                    .is_some_and(|name| rank_numbers(name).is_none())
                {
                    return Err("the profile: hunt.skills rank must be champion, giant, unique, titan or elite".to_owned());
                }
                match (skill.id, &skill.name) {
                    (Some(skill_id), None) => id("hunt.skills", skill_id)?,
                    (None, Some(name)) => named("a name in hunt.skills", name)?,
                    _ => return Err(
                        "the profile: a skill in hunt.skills has an id or a name: one of the two"
                            .to_owned(),
                    ),
                }
                if skill
                    .reuse_seconds
                    .is_some_and(|s| !s.is_finite() || s <= 0.0 || s > 86_400.0)
                {
                    return Err(format!(
                        "the profile: skill {} has a reuse time that is none",
                        skill
                            .name
                            .clone()
                            .unwrap_or_else(|| skill.id.unwrap_or_default().to_string())
                    ));
                }
            }
        }
        for skill in &self.buffs.skills {
            match skill {
                SkillRef::Id(skill_id) => id("buffs.skills", *skill_id)?,
                SkillRef::Name(name) => named("a name in buffs.skills", name)?,
            }
        }
        for emergency in &self.buffs.emergency {
            match &emergency.skill {
                SkillRef::Id(skill_id) => id("buffs.emergency", *skill_id)?,
                SkillRef::Name(name) => named("a name in buffs.emergency", name)?,
            }
            if emergency.health_below.is_none()
                && emergency.mana_below.is_none()
                && emergency.attackers.is_none()
            {
                return Err(
                    "the profile: a buff in buffs.emergency needs at least one of health_below, mana_below and attackers"
                        .to_owned(),
                );
            }
            let percent = |p: u32| (1..=100).contains(&p);
            if emergency.health_below.is_some_and(|p| !percent(p))
                || emergency.mana_below.is_some_and(|p| !percent(p))
            {
                return Err(
                    "the profile: buffs.emergency health_below and mana_below are percentages from 1 to 100"
                        .to_owned(),
                );
            }
            if emergency.attackers == Some(0) {
                return Err(
                    "the profile: buffs.emergency attackers is one or more monsters".to_owned(),
                );
            }
        }
        let by_name = self
            .buffs
            .skills
            .iter()
            .chain(self.buffs.emergency.iter().map(|e| &e.skill))
            .any(|s| matches!(s, SkillRef::Name(_)))
            || self
                .hunt
                .as_ref()
                .is_some_and(|h| h.skills.iter().any(|s| s.name.is_some()));
        if by_name && self.game.media.is_none() {
            return Err(
                "the profile: a skill given by its name needs game.media, which holds the names"
                    .to_owned(),
            );
        }
        let item_names = self
            .loot
            .as_ref()
            .is_some_and(|l| l.skip.iter().any(|i| matches!(i, ItemRef::Name(_))))
            || self
                .town
                .as_ref()
                .is_some_and(|t| t.sell.iter().any(|i| matches!(i, ItemRef::Name(_))));
        if item_names && self.game.media.is_none() {
            return Err(
                "the profile: an item given by its name needs game.media, which holds the names"
                    .to_owned(),
            );
        }
        if let Some(loot) = &self.loot {
            if let Some(radius) = loot.radius {
                if radius <= 0.0 || !(radius * obot_core::place::GAME_UNIT).is_finite() {
                    return Err("the profile: loot.radius must be finite and positive".to_owned());
                }
            }
            for item in &loot.skip {
                match item {
                    ItemRef::Id(item_id) => id("loot.skip", *item_id)?,
                    ItemRef::Name(name) => named("a name in loot.skip", name)?,
                }
            }
            for kind in &loot.leave {
                if crate::tables::ItemKind::named(kind).is_none() {
                    return Err(format!(
                        "the profile: loot.leave takes \"equipment\", \"potions\", \"return_scrolls\" and \"other\", not \"{kind}\""
                    ));
                }
            }
            if loot.degree_at_least.is_some_and(|d| !(1..=30).contains(&d)) {
                return Err("the profile: loot.degree_at_least is a degree from 1 to 30".to_owned());
            }
            if loot.rarity_at_least.is_some_and(|r| r > 6) {
                return Err(
                    "the profile: loot.rarity_at_least is a rarity from 0 to 6 (0 normal, 2 Seal, 3 set, 6 Seal set)"
                        .to_owned(),
                );
            }
            let filtered = !loot.leave.is_empty()
                || loot.degree_at_least.is_some()
                || loot.rarity_at_least.is_some();
            if filtered && self.game.media.is_none() {
                return Err(
                    "the profile: loot.leave, loot.degree_at_least and loot.rarity_at_least need game.media, which says what each item is"
                        .to_owned(),
                );
            }
            match loot.by.as_str() {
                "both" => {}
                "pet" => {
                    if !self.pets.as_ref().is_some_and(|pets| pets.fetch) {
                        return Err(
                            "the profile: loot.by = \"pet\" needs [pets] fetch = true".to_owned()
                        );
                    }
                }
                other => {
                    return Err(format!(
                        "the profile: loot.by is \"both\" or \"pet\", not \"{other}\""
                    ))
                }
            }
        }
        if self.game.map.is_some() && self.game.data.is_none() {
            return Err(
                "the profile: game.map needs game.data, which holds the map itself".to_owned(),
            );
        }
        for plugin in &self.plugins {
            match (&plugin.wasm, &plugin.run) {
                (Some(wasm), None) if !wasm.trim().is_empty() => {}
                (None, Some(run)) if run.first().is_some_and(|p| !p.trim().is_empty()) => {
                    if plugin.priority.is_some() {
                        return Err(
                            "the profile: priority is for a plugin compiled to WebAssembly; a program sends its actions through the API"
                                .to_owned(),
                        );
                    }
                }
                _ => {
                    return Err(
                        "the profile: a plugin is a file, wasm = \"...\", or a program, run = [\"...\"]"
                            .to_owned(),
                    );
                }
            }
            if let Some(name) = &plugin.name {
                if !obot_plugin_host::name_is_valid(name) {
                    return Err(format!(
                        "the profile: '{name}' is not a name for a plugin: one to thirty-two of a-z, 0-9, '-' and '_'"
                    ));
                }
            }
        }
        if let Some(pets) = &self.pets {
            if pets.call.iter().any(|id| *id <= 0) {
                return Err("the profile: pets.call takes item ids".to_owned());
            }
            if pets.call.is_empty() && !pets.attack && !pets.fetch {
                return Err(
                    "the profile: [pets] needs call, attack or fetch to do anything".to_owned(),
                );
            }
        }
        if let Some(party) = &self.party {
            if !["nobody", "friends", "everybody"].contains(&party.accept.as_str()) {
                return Err("the profile: party.accept is nobody, friends or everybody".to_owned());
            }
            if party.accept == "friends" && party.friends.is_empty() {
                return Err(
                    "the profile: party.accept = \"friends\" needs names in party.friends"
                        .to_owned(),
                );
            }
            if party
                .friends
                .iter()
                .chain(&party.invite)
                .any(String::is_empty)
            {
                return Err("the profile: a player's name in [party] is empty".to_owned());
            }
        }
        if let Some(route) = &self.route {
            let whole = route
                .points
                .iter()
                .all(|point| point.len() == 2 && point.iter().all(|n| n.is_finite()));
            if route.points.is_empty() || !whole {
                return Err(
                    "the profile: route.points needs at least one point, each an x and a z"
                        .to_owned(),
                );
            }
        }
        if let Some(town) = &self.town {
            if let Some(npc) = &town.npc {
                named("town.npc", npc)?;
            }
            for stock in &town.stock {
                id("town.stock", stock.item)?;
                if stock.up_to == 0 || stock.up_to < stock.at_least {
                    return Err(format!(
                        "the profile: the stock of item {} needs up_to above 0 and not under at_least",
                        stock.item
                    ));
                }
            }
            for item in &town.sell {
                match item {
                    ItemRef::Id(item_id) => id("town.sell", *item_id)?,
                    ItemRef::Name(name) => named("a name in town.sell", name)?,
                }
            }
            if town.max_stacks == Some(0) {
                return Err("the profile: town.max_stacks is 1 or more".to_owned());
            }
            if town.worn_below.is_some_and(|p| p == 0 || p > 100) {
                return Err("the profile: town.worn_below is a percentage, 1 to 100".to_owned());
            }
            if self.game.media.is_none() {
                return Err(
                    "the profile: [town] needs game.media, which says which items are return scrolls"
                        .to_owned(),
                );
            }
        }
        if let Some(potions) = self.potions {
            for (what, percent) in [
                ("potions.health_below", potions.health_below),
                ("potions.mana_below", potions.mana_below),
            ] {
                if percent.is_some_and(|p| !(1..=100).contains(&p)) {
                    return Err(format!("the profile: {what} is a percentage from 1 to 100"));
                }
            }
            if self.game.media.is_none() {
                return Err(
                    "the profile: [potions] needs game.media, which says which items are potions"
                        .to_owned(),
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r#"
        [server]
        addr = "10.0.0.5:15779"
        user = "ann"
        character = "Bo"

        [game]
        media = "/games/Media.pk2"

        [hunt]
        monsters = "Wolf"
        area = { x = -200.0, z = -880.0, radius = 250.0 }
        skills = [{ id = 3 }, { id = 41, reuse_seconds = 4.5 }]

        [buffs]
        skills = [113]

        [loot]
        skip = [4]

        [potions]
        health_below = 70
    "#;

    #[test]
    fn a_window_edits_the_keys_and_the_text_follows() {
        let text = "[hunt]\nmonsters = \"Mangyang\"\narea = { x = 6811.0, y = 1197.0, radius = 40.0 }\n\n[[plugin]]\nwasm = \"p.wasm\"\n";
        let fields = Profile::fields_of(text).unwrap();
        assert_eq!(fields["hunt"]["monsters"], "Mangyang");
        assert_eq!(fields["hunt"]["area"]["x"], 6811.0);
        // No default is added.
        assert!(fields.get("loot").is_none());
        // As a window sends them back: every number a fraction, a key
        // taken away by null, a section added.
        let edited = serde_json::json!({
            "hunt": {"monsters": "Mangyang", "area": {"x": 6811.0, "y": 1197.0, "radius": 40.0}, "skills": null},
            "loot": {"skip": [4.0, 9.0], "degree_at_least": 8.0, "radius": 12.5},
            "potions": {"health_below": 60.0},
            "plugin": [{"wasm": "p.wasm"}]
        });
        let text = Profile::text_of(&edited).unwrap();
        let profile = Profile::parse_embedded(&text, "Bo", Some("m.pk2"), None).unwrap();
        let loot = profile.loot.unwrap();
        assert_eq!(loot.radius, Some(12.5));
        assert_eq!(
            (loot.skip, loot.degree_at_least),
            (vec![ItemRef::Id(4), ItemRef::Id(9)], Some(8))
        );
        assert_eq!(profile.potions.unwrap().health_below, Some(60));
        assert_eq!(profile.hunt.unwrap().area.unwrap().radius, 40.0);
        // What the window does not know of is kept.
        assert_eq!(profile.plugins.len(), 1);
        // A fraction stays one; what is not an object is refused.
        let half = Profile::text_of(
            &serde_json::json!({"hunt": {"skills": [{"id": 3, "reuse_seconds": 4.5}]}}),
        )
        .unwrap();
        assert!(half.contains("4.5"), "{half}");
        assert!(Profile::text_of(&serde_json::json!([1])).is_err());
        assert!(Profile::fields_of("[hunt").is_err());
    }

    #[test]
    fn dungeon_circles_require_a_dungeon_and_local_coordinates() {
        let parse = |area: &str| {
            Profile::parse_embedded(
                &format!("[hunt.area]\n{area}\nradius=300"),
                "Bo",
                Some("Media.pk2"),
                None,
            )
        };
        let good = parse("x=-18\nz=25\ndungeon=32772").unwrap();
        assert_eq!(good.hunt.unwrap().area.unwrap().dungeon, Some(32772));
        assert!(parse("x=5\ny=9\ndungeon=32772").is_err());
        assert!(parse("x=5\nz=9\ndungeon=100").is_err());
    }

    #[test]
    fn the_session_table_says_whether_to_relog() {
        let profile = Profile::parse(
            "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n[session]\nrelog = true\nrelog_delay_seconds = 2.5\n",
        )
        .unwrap();
        assert_eq!(
            profile.relog_delay(),
            Some(std::time::Duration::from_secs_f32(2.5))
        );

        // Without the table, or with relog off, the program ends when the
        // connection does.
        let plain = Profile::parse("[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n").unwrap();
        assert_eq!(plain.relog_delay(), None);
        let off = Profile::parse(
            "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n[session]\nrelog = false\nrelog_delay_seconds = 2.0\n",
        )
        .unwrap();
        assert_eq!(off.relog_delay(), None);

        // A negative delay is refused, and an unknown key with it.
        let negative = Profile::parse(
            "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n[session]\nrelog = true\nrelog_delay_seconds = -1.0\n",
        );
        assert!(negative.is_err());
        let typo = Profile::parse(
            "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n[session]\nreogn = true\n",
        );
        assert!(typo.is_err());
    }

    #[test]
    fn an_emergency_buff_needs_a_condition_and_a_skill() {
        let parse = |extra: &str| {
            Profile::parse(&format!(
                "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n[buffs]\nemergency = [{extra}]\n"
            ))
        };
        let good = parse("{ skill = 301, health_below = 50 }").unwrap();
        assert_eq!(good.buffs.emergency.len(), 1);
        assert_eq!(good.buffs.emergency[0].skill, SkillRef::Id(301));
        assert_eq!(good.buffs.emergency[0].health_below, Some(50));
        assert!(parse("{ skill = 301 }").is_err());
        assert!(parse("{ skill = 301, health_below = 0 }").is_err());
        assert!(parse("{ skill = 301, attackers = 0 }").is_err());
        // A name needs the game files that hold it.
        assert!(parse("{ skill = \"Group Healing\", mana_below = 20 }").is_err());
    }

    #[test]
    fn a_script_needs_lines_or_a_file() {
        let parse = |extra: &str| {
            Profile::parse(&format!(
                "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n{extra}"
            ))
        };
        let good = parse("[script]\nlines = [\"walk 1 2\"]\n").unwrap();
        assert_eq!(good.script.unwrap().lines, ["walk 1 2"]);
        assert!(parse("[script]\nlines = []\n").is_err());
        assert!(parse("[script]\nfile = \"\"\n").is_err());
        assert!(parse("[script]\nfile = \"farm.txt\"\n").is_ok());
    }

    #[test]
    fn the_example_for_the_game_is_a_good_profile() {
        let profile =
            Profile::parse_embedded(Profile::EMBEDDED_EXAMPLE, "Bo", Some("Media.pk2"), None)
                .unwrap();
        assert!(profile.hunt.is_some() && profile.loot.is_some());
        assert_eq!(profile.potions.unwrap().health_below, Some(60));
        assert!(profile.party.is_none() && profile.pets.is_none());

        // With every setting that is turned off turned on.
        let all: String = Profile::EMBEDDED_EXAMPLE
            .lines()
            .map(|line| match line.strip_prefix('#') {
                Some(rest) if !rest.starts_with(' ') && !rest.is_empty() => rest,
                _ => line,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let profile = Profile::parse_embedded(&all, "Bo", Some("Media.pk2"), None).unwrap();
        assert_eq!(profile.hunt.unwrap().skills.len(), 2);
        assert_eq!(
            profile.buffs.skills,
            vec![
                SkillRef::Name("Castle Shield".to_owned()),
                SkillRef::Id(113)
            ]
        );
        assert!(profile.revive.is_some() && profile.pets.is_some());
        assert_eq!(profile.party.unwrap().friends, vec!["Name".to_owned()]);
    }

    #[test]
    fn reads_a_whole_profile() {
        let profile = Profile::parse(FULL).unwrap();
        assert_eq!(profile.server.addr, "10.0.0.5:15779");
        assert_eq!(profile.game.media.as_deref(), Some("/games/Media.pk2"));
        let hunt = profile.hunt.unwrap();
        assert_eq!(hunt.monsters, "Wolf");
        assert_eq!(
            hunt.area,
            Some(Area {
                dungeon: None,
                x: -200.0,
                z: Some(-880.0),
                y: None,
                radius: 250.0
            })
        );
        assert_eq!(
            hunt.skills,
            [
                SkillUse {
                    rank: None,
                    id: Some(3),
                    name: None,
                    reuse_seconds: None
                },
                SkillUse {
                    rank: None,
                    id: Some(41),
                    name: None,
                    reuse_seconds: Some(4.5)
                },
            ]
        );
        assert_eq!(profile.buffs.skills, [SkillRef::Id(113)]);
        let loot = profile.loot.unwrap();
        assert_eq!(loot.radius, None);
        assert_eq!((loot.gold_only, loot.skip), (false, vec![ItemRef::Id(4)]));
        assert_eq!(
            (
                loot.leave.len(),
                loot.degree_at_least,
                loot.seals,
                loot.by.as_str()
            ),
            (0, None, true, "both")
        );
        assert_eq!(
            profile.potions,
            Some(PotionsProfile {
                health_below: Some(70),
                ..PotionsProfile::default()
            })
        );
    }

    #[test]
    fn the_least_profile_is_a_server() {
        let profile = Profile::parse("[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n").unwrap();
        assert_eq!(profile.server.device, None);
        let with = "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\ndevice = \"obot.device\"\n";
        assert_eq!(
            Profile::parse(with).unwrap().server.device.as_deref(),
            Some("obot.device")
        );
        assert!(Profile::parse(&with.replace("obot.device", " ")).is_err());

        // Through a client's bridge: no account, since the client is logged
        // in; the character is still named, and checked against the
        // client's.
        assert_eq!(profile.bridge, None);
        let bridged =
            Profile::parse("[server]\ncharacter = \"Bo\"\n[bridge]\ntoken = \"b.token\"\n")
                .unwrap();
        let bridge = bridged.bridge.unwrap();
        assert_eq!(
            (bridge.token.as_str(), bridge.addr.as_str()),
            ("b.token", "127.0.0.1:15795")
        );
        assert!(Profile::parse("[server]\ncharacter = \"Bo\"\n").is_err());
        assert!(Profile::parse("[server]\ncharacter = \"Bo\"\n[bridge]\ntoken = \"\"\n").is_err());
        assert_eq!(profile.server.addr, DEFAULT_ADDR);
        assert_eq!(profile.game, Game::default());
        assert!(profile.hunt.is_none() && profile.loot.is_none() && profile.potions.is_none());
        assert!(profile.buffs.skills.is_empty());
        // A hunt with nothing said hunts anything.
        let hunting =
            Profile::parse("[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n[hunt]\n").unwrap();
        assert_eq!(hunting.hunt.unwrap().monsters, "any");
    }

    #[test]
    fn refuses_what_it_does_not_know_without_repeating_the_file() {
        let text = "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\npassword = \"hunter2secret\"\n";
        let error = Profile::parse(text).unwrap_err();
        assert!(error.contains("password"), "{error}");
        assert!(!error.contains("hunter2secret"), "{error}");
    }

    #[test]
    fn reads_the_alerts_not_wanted() {
        use obot_core::AlertKind;
        let base = "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n";
        let every = Profile::parse(base).unwrap().alerter();
        assert!(AlertKind::ALL.iter().all(|k| every.tells(*k)));
        let some = Profile::parse(&format!(
            "{base}[alerts]\noff = [\"unique\", \"whisper\"]\n"
        ))
        .unwrap()
        .alerter();
        assert!(!some.tells(AlertKind::Unique) && !some.tells(AlertKind::Whisper));
        assert!(some.tells(AlertKind::Died));
        let wrong = Profile::parse(&format!("{base}[alerts]\noff = [\"uniqe\"]\n")).unwrap_err();
        assert!(wrong.contains("alerts.off"), "{wrong}");
    }

    #[test]
    fn reads_the_town_and_the_revive() {
        let text = "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n[game]\nmedia = \"m.pk2\"\n\
                    [town]\nnpc = \"Herbalist\"\nrepair = true\nsell = [900]\nmax_stacks = 40\nworn_below = 20\n\
                    stock = [{ item = 4, at_least = 5, up_to = 50 }]\n[revive]\n";
        let profile = Profile::parse(text).unwrap();
        let town = profile.town.unwrap();
        assert_eq!(town.npc.as_deref(), Some("Herbalist"));
        assert!(town.repair);
        assert_eq!(
            town.stock,
            [StockProfile {
                item: 4,
                at_least: 5,
                up_to: 50
            }]
        );
        assert_eq!(
            (town.sell, town.max_stacks),
            (vec![ItemRef::Id(900)], Some(40))
        );
        assert_eq!(town.worn_below, Some(20));
        assert_eq!(profile.revive, Some(ReviveProfile::default()));
        let base = "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n";
        // Skills by name.
        let named = Profile::parse(&format!(
            "{base}[game]\nmedia = \"m.pk2\"\n[hunt]\nskills = [{{ name = \"Bloody Strike\" }}]\n[buffs]\nskills = [113, \"Grass Walk\"]\n"
        ))
        .unwrap();
        assert_eq!(
            named.buffs.skills,
            [SkillRef::Id(113), SkillRef::Name("Grass Walk".to_owned())]
        );
        assert_eq!(
            named.hunt.unwrap().skills[0].name.as_deref(),
            Some("Bloody Strike")
        );
        // An area as the minimap shows it.
        let game = Profile::parse(&format!(
            "{base}[hunt]\narea = {{ x = 6452.0, y = 786.0, radius = 50.0 }}\n"
        ))
        .unwrap();
        assert_eq!(
            game.hunt.unwrap().area,
            Some(Area {
                dungeon: None,
                x: 6452.0,
                z: None,
                y: Some(786.0),
                radius: 50.0
            })
        );
        for more in [
            // Both kinds of coordinates, or neither.
            "[hunt]\narea = { x = 1.0, y = 2.0, z = 3.0, radius = 4.0 }\n",
            "[hunt]\narea = { x = 1.0, radius = 4.0 }\n",
            // Without the game files.
            "[town]\n",
            "[game]\nmedia = \"m.pk2\"\n[town]\nstock = [{ item = 4, at_least = 5, up_to = 4 }]\n",
            "[game]\nmedia = \"m.pk2\"\n[town]\nstock = [{ item = 0, at_least = 0, up_to = 4 }]\n",
            "[game]\nmedia = \"m.pk2\"\n[town]\nsell = [0]\n",
            "[game]\nmedia = \"m.pk2\"\n[town]\nmax_stacks = 0\n",
            "[game]\nmedia = \"m.pk2\"\n[town]\nworn_below = 0\n",
            "[game]\nmedia = \"m.pk2\"\n[town]\nworn_below = 101\n",
            "[game]\nmedia = \"m.pk2\"\n[town]\nnpc = \"\"\n",
        ] {
            assert!(Profile::parse(&format!("{base}{more}")).is_err(), "{more}");
        }
    }

    #[test]
    fn reads_the_map_files() {
        let base = "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n[game]\n";
        let profile =
            Profile::parse(&format!("{base}data = \"d.pk2\"\nmap = \"m.pk2\"\n")).unwrap();
        assert_eq!(profile.game.data.as_deref(), Some("d.pk2"));
        assert_eq!(profile.game.map.as_deref(), Some("m.pk2"));
        assert!(Profile::parse(&format!("{base}map = \"m.pk2\"\n")).is_err());
    }

    #[test]
    fn reads_plugins() {
        let base = "[server]\nuser = \"u\"\ncharacter = \"c\"\n";
        assert!(Profile::parse(base).unwrap().plugins.is_empty());
        let profile = Profile::parse(&format!(
            "{base}[[plugin]]\nwasm = \"a.wasm\"\n[[plugin]]\nwasm = \"b.wasm\"\nname = \"second\"\npriority = -2\n[[plugin]]\nrun = [\"python3\", \"c.py\"]\n[[plugin]]\nrun = [\"d\"]\nname = \"fourth\"\n"
        ))
        .unwrap();
        let file = |wasm: &str, name: Option<&str>, priority| PluginProfile {
            wasm: Some(wasm.to_owned()),
            run: None,
            name: name.map(str::to_owned),
            priority,
        };
        assert_eq!(profile.plugins[0], file("a.wasm", None, None));
        assert_eq!(profile.plugins[1], file("b.wasm", Some("second"), Some(-2)));
        assert_eq!(profile.plugins[0].program(), None);
        let run = ["python3".to_owned(), "c.py".to_owned()];
        assert_eq!(
            profile.plugins[2].program(),
            Some(("python3 c.py".to_owned(), &run[..]))
        );
        assert_eq!(profile.plugins[3].program().unwrap().0, "fourth");
        for bad in [
            "[[plugin]]\n",
            "[[plugin]]\nwasm = \" \"\n",
            "[[plugin]]\nrun = []\n",
            "[[plugin]]\nrun = [\"\"]\n",
            "[[plugin]]\nwasm = \"a.wasm\"\nrun = [\"b\"]\n",
            "[[plugin]]\nrun = [\"b\"]\npriority = 3\n",
            "[[plugin]]\nwasm = \"a.wasm\"\nname = \"Not A Name\"\n",
            "[[plugin]]\nwasm = \"a.wasm\"\nlane = \"body\"\n",
        ] {
            assert!(Profile::parse(&format!("{base}{bad}")).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_pets() {
        let base = "[server]\nuser = \"u\"\ncharacter = \"c\"\n";
        let profile =
            Profile::parse(&format!("{base}[pets]\ncall = [9001]\nfetch = true\n")).unwrap();
        let pets = profile.pets.unwrap();
        assert_eq!(pets.call, [9001]);
        assert!(pets.fetch && !pets.attack);
        for bad in ["[pets]\n", "[pets]\ncall = [0]\n", "[pets]\nfeed = true\n"] {
            assert!(Profile::parse(&format!("{base}{bad}")).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_party_keeping() {
        let base = "[server]\nuser = \"u\"\ncharacter = \"c\"\n";
        let profile = Profile::parse(&format!(
            "{base}[party]\naccept = \"friends\"\nfriends = [\"Ann\"]\ninvite = [\"Bob\"]\nexp_share = true\n"
        ))
        .unwrap();
        let party = profile.party.unwrap();
        assert_eq!(party.accept, "friends");
        assert_eq!(party.friends, ["Ann"]);
        assert_eq!(party.invite, ["Bob"]);
        assert!(party.exp_share && !party.item_share && !party.anyone_invites);
        // With nothing said, every invitation is declined.
        let quiet = Profile::parse(&format!("{base}[party]\n")).unwrap();
        assert_eq!(quiet.party.unwrap().accept, "nobody");
        for bad in [
            "[party]\naccept = \"all\"\n",
            "[party]\naccept = \"friends\"\n",
            "[party]\ninvite = [\"\"]\n",
            "[party]\nleader = \"Ann\"\n",
        ] {
            assert!(Profile::parse(&format!("{base}{bad}")).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_a_route() {
        let base = "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n";
        let profile = Profile::parse(&format!(
            "{base}[route]\npoints = [[0.0, 1.5], [-2.0, 3.0]]\n"
        ))
        .unwrap();
        assert_eq!(
            profile.route.unwrap().points,
            [vec![0.0, 1.5], vec![-2.0, 3.0]]
        );
        for more in [
            "[route]\n",
            "[route]\npoints = []\n",
            "[route]\npoints = [[1.0]]\n",
            "[route]\npoints = [[1.0, 2.0, 3.0]]\n",
            "[route]\npoints = [[1.0, inf]]\n",
        ] {
            assert!(Profile::parse(&format!("{base}{more}")).is_err(), "{more}");
        }
    }

    #[test]
    fn refuses_values_that_make_no_sense() {
        let base = "[server]\nuser = \"ann\"\ncharacter = \"Bo\"\n";
        for more in [
            "[hunt]\nskills = [{ id = 0 }]\n",
            "[hunt]\nskills = [{ id = 4, rank = \"other\" }]\n",
            "[hunt]\nskills = [{ id = 3, name = \"X\" }]\n",
            "[hunt]\nskills = [{ reuse_seconds = 2.0 }]\n",
            "[hunt]\nskills = [{ name = \"X\" }]\n",
            "[buffs]\nskills = [\"Grass Walk\"]\n",
            "[game]\nmedia = \"m.pk2\"\n[buffs]\nskills = [\" \"]\n",
            "[hunt]\nskills = [{ id = 3, reuse_seconds = 0.0 }]\n",
            "[hunt]\narea = { x = 1.0, z = 2.0, radius = 0.0 }\n",
            "[hunt]\n[[hunt.areas]]\nname = \" \"\nx = 1.0\ny = 2.0\nradius = 3.0\n",
            "[hunt]\n[[hunt.areas]]\nname = \"A\"\nx = 1.0\ny = 2.0\nradius = 0.0\n",
            "[hunt]\n[[hunt.areas]]\nname = \"A\"\nx = 1.0\ny = 2.0\nradius = 3.0\nlevels = [9, 1]\n",
            "[hunt]\n[[hunt.areas]]\nname = \"A\"\nx = 1.0\ny = 2.0\nradius = 3.0\n[[hunt.areas]]\nname = \"a\"\nx = 1.0\ny = 2.0\nradius = 3.0\n",
            "[hunt]\nmonsters = \" \"\n",
            "[hunt]\nmonsters = \"Wolf, \"\n",
            "[hunt]\nskip = [\"\"]\n",
            "[hunt]\nskip_ranks = [\"boss\"]\n",
            "[hunt]\nprefer_ranks = [\"boss\"]\n",
            "[hunt]\nlower_first = 1\n",
            "[hunt]\nprotect_party = 1\n",
            "[hunt]\nprotect_name = ' '\n",
            "[hunt]\nprotect_name = 'Ann,Bob'\n",
            "[buffs]\nskills = [-1]\n",
            "[loot]\nradius = 0\n",
            "[loot]\nradius = -1.0\n",
            "[loot]\nradius = nan\n",
            "[loot]\nradius = inf\n",
            "[loot]\nradius = 1e38\n",
            "[loot]\nskip = [0]\n",
            "[loot]\nleave = [\"gold\"]\n",
            "[loot]\nby = \"pet\"\n",
            "[loot]\nby = \"nobody\"\n",
            "[game]\nmedia = \"m.pk2\"\n[loot]\ndegree_at_least = 0\n",
            "[loot]\ndegree_at_least = 8\n",
            "[game]\nmedia = \"m.pk2\"\n[potions]\nhealth_below = 0\n",
            "[game]\nmedia = \"m.pk2\"\n[potions]\nmana_below = 101\n",
            // Potions without the game files.
            "[potions]\nhealth_below = 50\n",
        ] {
            assert!(Profile::parse(&format!("{base}{more}")).is_err(), "{more}");
        }
        assert!(Profile::parse("[server]\nuser = \"\"\ncharacter = \"Bo\"\n").is_err());
        assert!(Profile::parse("not toml at all [").is_err());
    }
}
