//! The window's contents, drawn from the model. Drawing asks nothing of
//! the network: what the person does comes back as commands.

use eframe::egui;
use egui::{Color32, Pos2, Rect, Sense, Stroke, Vec2};
use obot_api::pb;
use obot_api::pb::act_request::Action as A;
use obot_api::words;

use crate::model::{Link, Model};
use crate::names::Names;
use crate::settings::{Editor, Section};
use crate::worker::Command;

/// The pages of the middle of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Page {
    /// Full character and party details in narrow windows.
    Character,
    /// The bodies around the character, from above.
    #[default]
    Map,
    /// The same bodies as a list.
    Around,
    /// The bag.
    Bag,
    /// Settings for one part of the local profile.
    Settings(Section),
}

/// What the window itself remembers: what is typed and what is shown.
pub struct View {
    editor: Editor,
    pub names: Names,
    /// The API's address, as typed.
    pub addr: String,
    /// The API's token, as typed. It is shown as dots and kept nowhere
    /// else.
    pub token: String,
    /// The page shown.
    pub page: Page,
    /// How many of the map's units the map shows from its middle to its
    /// nearer edge.
    pub reach: f32,
    /// The channel the next line of chat goes to.
    pub chat_channel: pb::ChatChannel,
    /// Whom a whisper is for, as typed.
    pub chat_to: String,
    /// The line of chat being typed.
    pub chat_text: String,
}

impl View {
    pub fn open_profile(&mut self, path: String) {
        self.editor.open_path(path);
        self.page = Page::Settings(Section::Training);
    }

    /// A view that will connect to `addr`.
    pub fn new(addr: String, token: String) -> Self {
        View {
            editor: Editor::default(),
            names: Names::default(),
            addr,
            token,
            page: Page::default(),
            reach: 300.0,
            chat_channel: pb::ChatChannel::All,
            chat_to: String::new(),
            chat_text: String::new(),
        }
    }
}

const MONSTER: Color32 = Color32::from_rgb(214, 86, 74);
const PLAYER: Color32 = Color32::from_rgb(92, 170, 96);
const NPC: Color32 = Color32::from_rgb(86, 146, 214);
const ITEM: Color32 = Color32::from_rgb(222, 184, 74);
const OTHER: Color32 = Color32::from_rgb(160, 160, 160);
const HEALTH: Color32 = Color32::from_rgb(178, 58, 58);
const MANA: Color32 = Color32::from_rgb(58, 98, 178);

fn kind_colour(kind: i32) -> Color32 {
    match pb::EntityKind::try_from(kind) {
        Ok(pb::EntityKind::Monster) => MONSTER,
        Ok(pb::EntityKind::Player) => PLAYER,
        Ok(pb::EntityKind::Npc) => NPC,
        Ok(pb::EntityKind::GroundItem) => ITEM,
        _ => OTHER,
    }
}

fn act(action: A) -> Command {
    Command::Act(pb::ActRequest {
        action: Some(action),
    })
}

/// A body's name, or its id when it has none.
fn label_of(e: &pb::Entity, names: &Names) -> String {
    match (&e.name, &e.item) {
        (Some(name), _) => name.clone(),
        (None, Some(item)) if item.gold => format!("{} gold", item.quantity),
        (None, Some(item)) => format!("{} of item {}", item.quantity, names.item(item.item_id)),
        (None, None) => words::id_words(&e.id),
    }
}

/// The map's point under a point of the screen: the character is at the
/// middle, the map's x runs right and its z runs up.
pub fn map_point(me: pb::Position, middle: Pos2, scale: f32, at: Pos2) -> pb::Position {
    pb::Position {
        x: me.x + (at.x - middle.x) / scale,
        y: me.y,
        z: me.z - (at.y - middle.y) / scale,
    }
}

/// The screen's point for a point of the map. See [`map_point`].
pub fn screen_point(me: pb::Position, middle: Pos2, scale: f32, at: pb::Position) -> Pos2 {
    Pos2::new(
        middle.x + (at.x - me.x) * scale,
        middle.y - (at.z - me.z) * scale,
    )
}

fn bar(ui: &mut egui::Ui, what: &str, gauge: &Option<pb::Gauge>, colour: Color32) {
    let part = match gauge {
        Some(g) if g.max > 0 => g.current as f32 / g.max as f32,
        _ => 0.0,
    };
    ui.add(
        egui::ProgressBar::new(part)
            .fill(colour)
            .text(format!("{what} {}", words::gauge(gauge))),
    );
}

fn top(ui: &mut egui::Ui, model: &Model, view: &mut View, out: &mut Vec<Command>) {
    ui.horizontal_wrapped(|ui| {
        ui.heading("oBot");
        ui.separator();
        match &model.link {
            Link::Connected => {
                if model.running() {
                    if ui.button("Stop the bot").clicked() {
                        out.push(Command::Stop);
                    }
                } else if ui.button("Start the bot").clicked() {
                    out.push(Command::Start);
                }
                if ui.button("Stop walking").clicked() {
                    out.push(act(A::StopWalking(pb::StopWalking {})));
                }
                ui.separator();
                ui.label(format!("connected to {}", view.addr));
                if ui.button("Disconnect").clicked() {
                    out.push(Command::Disconnect);
                }
            }
            Link::Connecting => {
                ui.label(format!("connecting to {} …", view.addr));
            }
            Link::Idle | Link::Lost(_) => {
                ui.label("API");
                ui.add(egui::TextEdit::singleline(&mut view.addr).desired_width(150.0));
                ui.label("token");
                ui.add(
                    egui::TextEdit::singleline(&mut view.token)
                        .password(true)
                        .desired_width(150.0),
                );
                if ui.button("Connect").clicked() {
                    out.push(Command::Connect {
                        addr: view.addr.trim().to_owned(),
                        token: view.token.clone(),
                    });
                }
                if let Link::Lost(why) = &model.link {
                    ui.colored_label(MONSTER, why);
                }
            }
        }
    });
}

fn character(ui: &mut egui::Ui, model: &Model, names: &Names, out: &mut Vec<Command>) {
    ui.heading("Character");
    let Some(status) = &model.status else {
        ui.label("Nothing is known yet.");
        return;
    };
    if !status.connected {
        ui.label("The bot is not connected to the game.");
    } else if !status.in_world {
        ui.label("The bot is connected, not in the world.");
    } else {
        ui.label(format!("Zone: {}", status.zone));
        ui.label(format!("At: {}", words::point(&status.position)));
    }
    bar(ui, "HP", &status.health, HEALTH);
    bar(ui, "MP", &status.mana, MANA);
    egui::Grid::new("facts").num_columns(2).show(ui, |ui| {
        let mut fact = |name: &str, value: Option<String>| {
            ui.label(name);
            ui.label(value.unwrap_or_else(|| "unknown".to_owned()));
            ui.end_row();
        };
        fact("Level", status.level.map(|n| n.to_string()));
        fact("Gold", status.gold.map(|n| n.to_string()));
        fact("Skill points", status.skill_points.map(|n| n.to_string()));
        fact("Speed", status.speed.map(|n| format!("{n:.0}")));
    });
    ui.separator();
    ui.strong(if model.running() {
        "The bot is running"
    } else {
        "The bot is stopped"
    });
    if status.behaviours.is_empty() {
        ui.label("It was given nothing to do.");
    } else {
        ui.label(format!("Behaviours: {}", status.behaviours.join(", ")));
    }
    if !status.skills.is_empty() {
        let skills: Vec<String> = status.skills.iter().map(i64::to_string).collect();
        ui.label(format!("Skills: {}", skills.join(", ")));
    }
    for buff in &status.buffs {
        ui.label(match buff.remaining_seconds {
            Some(left) => format!("Buff of skill {} ({left:.0} s left)", buff.skill),
            None => format!("Buff of skill {}", buff.skill),
        });
    }
    if let Some(invitation) = &status.invitation {
        ui.separator();
        ui.strong("Invitation");
        let by = invitation.by.as_ref().map(|id| (id.space, id.raw));
        let who = by
            .and_then(|key| model.entities.get(&key))
            .map_or_else(|| words::id_words(&invitation.by), |e| label_of(e, names));
        ui.label(format!(
            "{who} invites the character to {}.",
            if invitation.join {
                "join their party"
            } else {
                "form a party"
            }
        ));
        ui.label(words::flags_words(&invitation.flags));
        ui.horizontal(|ui| {
            if ui.button("Accept").clicked() {
                out.push(act(A::PartyAnswer(pb::PartyAnswer { accept: true })));
            }
            if ui.button("Decline").clicked() {
                out.push(act(A::PartyAnswer(pb::PartyAnswer { accept: false })));
            }
        });
    }
    if !status.pets.is_empty() {
        ui.separator();
        ui.strong("Pets");
        for pet in &status.pets {
            ui.horizontal(|ui| {
                ui.label(words::pet_words(pet));
                if let Some(id) = pet.id {
                    if ui.small_button("Put away").clicked() {
                        out.push(act(A::PetRecall(id)));
                    }
                }
            });
        }
    }
    if let Some(party) = &status.party {
        ui.separator();
        ui.strong(format!("Party ({})", party.members.len()));
        ui.label(words::flags_words(&party.flags));
        let leads = party.leader == status.me;
        for member in &party.members {
            ui.horizontal(|ui| {
                let mut line = words::member_words(member);
                if member.id == party.leader {
                    line += " (leader)";
                }
                ui.label(line);
                if leads && member.id != status.me {
                    if let Some(id) = member.id {
                        if ui.small_button("Put out").clicked() {
                            out.push(act(A::PartyKick(id)));
                        }
                    }
                }
            });
        }
        if ui.button("Leave the party").clicked() {
            out.push(act(A::PartyLeave(pb::PartyLeave {})));
        }
    }
    if model.missed > 0 {
        ui.separator();
        ui.label(format!(
            "{} event(s) of the bot's stream never arrived.",
            model.missed
        ));
    }
}

/// The line where chat is typed. Enter in the text, or the button, says it.
fn chat_line(ui: &mut egui::Ui, view: &mut View, out: &mut Vec<Command>) {
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("chat channel")
            .selected_text(words::channel_words(view.chat_channel as i32))
            .show_ui(ui, |ui| {
                for channel in [
                    pb::ChatChannel::All,
                    pb::ChatChannel::Party,
                    pb::ChatChannel::Guild,
                    pb::ChatChannel::Union,
                    pb::ChatChannel::Academy,
                    pb::ChatChannel::Whisper,
                ] {
                    ui.selectable_value(
                        &mut view.chat_channel,
                        channel,
                        words::channel_words(channel as i32),
                    );
                }
            });
        let whisper = view.chat_channel == pb::ChatChannel::Whisper;
        if whisper {
            ui.add(
                egui::TextEdit::singleline(&mut view.chat_to)
                    .hint_text("to")
                    .desired_width(90.0),
            );
        }
        let typed = ui.add(
            egui::TextEdit::singleline(&mut view.chat_text)
                .hint_text("say something")
                .desired_width(ui.available_width() - 60.0),
        );
        let entered = typed.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let ready = !view.chat_text.is_empty() && (!whisper || !view.chat_to.trim().is_empty());
        if (ui.add_enabled(ready, egui::Button::new("Say")).clicked() || entered) && ready {
            out.push(act(A::Say(pb::Say {
                channel: view.chat_channel.into(),
                to: whisper.then(|| view.chat_to.trim().to_owned()),
                text: std::mem::take(&mut view.chat_text),
            })));
            typed.request_focus();
        }
    });
}

fn log(ui: &mut egui::Ui, model: &Model) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            for line in &model.log {
                ui.label(line);
            }
        });
}

fn map(ui: &mut egui::Ui, model: &Model, view: &mut View, out: &mut Vec<Command>) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Shows");
        ui.add(egui::Slider::new(&mut view.reach, 50.0..=2000.0).logarithmic(true));
        if !view.editor.drawing {
            ui.label("units. Click to walk or right-click to set a training area.");
        }
    });
    if view.editor.drawing && view.editor.polygon_bar(ui) {
        view.editor.drawing = false;
        view.page = Page::Settings(Section::Training);
        return;
    }
    if view.editor.drawing
        && (model.link != Link::Connected
            || model
                .status
                .as_ref()
                .and_then(|s| obot_core::place::to_game(&s.frame, 0.0, 0.0))
                .is_none())
    {
        ui.label("Drawing needs a connected character with minimap coordinates.");
        return;
    }
    ui.add_space(2.0);
    let size = ui.available_size().max(Vec2::splat(80.0));
    let (response, painter) = ui.allocate_painter(size, Sense::click());
    let rect: Rect = response.rect;
    painter.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
    let Some(me) = model.me() else {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "The character's place is not known.",
            egui::FontId::proportional(14.0),
            ui.visuals().text_color(),
        );
        return;
    };
    let middle = rect.center();
    let scale = rect.width().min(rect.height()) / 2.0 / view.reach.max(1.0);
    view.editor.circles(model, &painter, middle, scale);
    let faint = ui.visuals().weak_text_color();
    // A ring at half the reach and one at the reach, for the eye.
    for part in [0.5, 1.0] {
        painter.circle_stroke(middle, view.reach * part * scale, Stroke::new(1.0, faint));
    }
    if let Some(to) = model.status.as_ref().and_then(|s| s.destination) {
        let end = screen_point(me, middle, scale, to);
        painter.line_segment([middle, end], Stroke::new(1.0, PLAYER));
    }
    for (_, e) in model.around() {
        let Some(at) = e.position else { continue };
        let point = screen_point(me, middle, scale, at);
        if !rect.contains(point) {
            continue;
        }
        let colour = kind_colour(e.kind);
        if e.alive {
            painter.circle_filled(point, 4.0, colour);
        } else {
            painter.circle_stroke(point, 4.0, Stroke::new(1.0, colour));
        }
        if e.name.is_some() {
            painter.text(
                point + Vec2::new(6.0, 0.0),
                egui::Align2::LEFT_CENTER,
                label_of(e, &view.names),
                egui::FontId::proportional(11.0),
                faint,
            );
        }
    }
    painter.circle_filled(middle, 5.0, ui.visuals().strong_text_color());
    if view.editor.drawing {
        if response.clicked() {
            if let Some(at) = response.interact_pointer_pos() {
                view.editor
                    .add_vertex(model, map_point(me, middle, scale, at));
            }
        }
        return;
    }
    if response.secondary_clicked() && model.link == Link::Connected {
        if let Some(at) = response.interact_pointer_pos() {
            if view
                .editor
                .set_point(model, map_point(me, middle, scale, at))
            {
                view.page = Page::Settings(Section::Training);
            }
        }
    }
    if response.clicked() {
        if let Some(at) = response.interact_pointer_pos() {
            out.push(act(A::MoveTo(map_point(me, middle, scale, at))));
        }
    }
}

fn around(ui: &mut egui::Ui, model: &Model, names: &Names, out: &mut Vec<Command>) {
    let bodies = model.around();
    if bodies.is_empty() {
        ui.label("Nothing is in view.");
        return;
    }
    let status = model.status.as_ref();
    let me_id = status.and_then(|s| s.me);
    let party = status.and_then(|s| s.party.as_ref());
    let has_party = party.is_some();
    let in_party =
        |id: pb::EntityId| party.is_some_and(|p| p.members.iter().any(|m| m.id == Some(id)));
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("around")
                .num_columns(5)
                .striped(true)
                .show(ui, |ui| {
                    for heading in ["Kind", "Name", "Distance", "HP", ""] {
                        ui.strong(heading);
                    }
                    ui.end_row();
                    for (distance, e) in bodies {
                        ui.colored_label(kind_colour(e.kind), words::kind_words(e.kind));
                        ui.label(label_of(e, names));
                        ui.label(distance.map_or(String::new(), |d| format!("{d:.0}")));
                        ui.label(if e.health.is_some() {
                            words::gauge(&e.health)
                        } else {
                            String::new()
                        });
                        ui.horizontal(|ui| {
                            let Some(id) = e.id else { return };
                            let kind = pb::EntityKind::try_from(e.kind).ok();
                            if kind == Some(pb::EntityKind::Monster)
                                && e.alive
                                && ui.button("Attack").clicked()
                            {
                                out.push(act(A::Attack(id)));
                            }
                            if kind == Some(pb::EntityKind::GroundItem)
                                && ui.button("Pick up").clicked()
                            {
                                out.push(act(A::PickUp(id)));
                            }
                            if kind == Some(pb::EntityKind::Player)
                                && Some(id) != me_id
                                && !in_party(id)
                                && ui.button("Invite").clicked()
                            {
                                out.push(act(if has_party {
                                    A::PartyInvite(id)
                                } else {
                                    // A party formed from here shares
                                    // experience; the profile sets another
                                    // kind.
                                    A::PartyForm(pb::PartyForm {
                                        player: Some(id),
                                        flags: Some(pb::PartyFlags {
                                            exp_share: true,
                                            ..pb::PartyFlags::default()
                                        }),
                                    })
                                }));
                            }
                            if let (Some(at), Some(me)) = (e.position, model.me()) {
                                if ui.button("Walk to").clicked() {
                                    out.push(act(A::MoveTo(pb::Position { y: me.y, ..at })));
                                }
                            }
                        });
                        ui.end_row();
                    }
                });
        });
}

fn bag(ui: &mut egui::Ui, model: &Model, names: &Names, out: &mut Vec<Command>) {
    if model.inventory.is_empty() {
        ui.label("The bag is empty, or was not told yet.");
        return;
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("bag")
                .num_columns(4)
                .striped(true)
                .show(ui, |ui| {
                    for heading in ["Slot", "Item", "Quantity", ""] {
                        ui.strong(heading);
                    }
                    ui.end_row();
                    for stack in &model.inventory {
                        ui.label(stack.slot.to_string());
                        ui.label(names.item(stack.item_id));
                        ui.label(stack.quantity.to_string());
                        if ui.button("Use").clicked() {
                            out.push(act(A::UseItem(pb::UseItem { slot: stack.slot })));
                        }
                        ui.end_row();
                    }
                });
        });
}

/// Draws the window and returns what the person asked for.
pub fn draw(ui: &mut egui::Ui, model: &Model, view: &mut View) -> Vec<Command> {
    let mut out = Vec::new();
    let narrow = ui.available_width() < 820.0;
    if !narrow && view.page == Page::Character {
        view.page = Page::Map;
    }
    egui::Panel::top("top").show(ui, |ui| top(ui, model, view, &mut out));
    egui::Panel::left("navigation")
        .default_size(142.0)
        .show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.set_min_width(123.0);
                ui.strong("Session");
                if narrow {
                    ui.selectable_value(&mut view.page, Page::Character, "Character");
                }
                ui.selectable_value(&mut view.page, Page::Map, "Map");
                ui.selectable_value(
                    &mut view.page,
                    Page::Around,
                    format!("Around ({})", model.entities.len()),
                );
                ui.selectable_value(
                    &mut view.page,
                    Page::Bag,
                    format!("Bag ({})", model.inventory.len()),
                );
                ui.separator();
                ui.strong("Configuration");
                for &(section, title) in Section::ALL {
                    ui.selectable_value(&mut view.page, Page::Settings(section), title);
                }
                ui.separator();
                ui.small("Drop a profile (.toml) or Media.pk2 here");
                if !view.names.note().is_empty() {
                    ui.label(view.names.note());
                }
            });
        });
    if !narrow {
        egui::Panel::right("character")
            .default_size(240.0)
            .resizable(true)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .show(ui, |ui| character(ui, model, &view.names, &mut out));
            });
    }
    egui::Panel::bottom("log")
        .resizable(true)
        .default_size(150.0)
        .show(ui, |ui| {
            if model.link == Link::Connected {
                chat_line(ui, view, &mut out);
            }
            log(ui, model);
        });
    if view.page != Page::Map {
        view.editor.drawing = false;
    }
    egui::CentralPanel::default().show(ui, |ui| match view.page {
        Page::Character => {
            egui::ScrollArea::vertical().show(ui, |ui| character(ui, model, &view.names, &mut out));
        }
        Page::Map => map(ui, model, view, &mut out),
        Page::Around => around(ui, model, &view.names, &mut out),
        Page::Bag => bag(ui, model, &view.names, &mut out),
        Page::Settings(section) => {
            view.editor.draw(ui, section, model, &view.names, &mut out);
            if view.editor.drawing {
                view.page = Page::Map;
            }
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Update;
    use egui::epaint::Shape;

    fn texts_of(shape: &Shape, out: &mut Vec<String>) {
        match shape {
            Shape::Text(text) => out.push(text.galley.text().to_owned()),
            Shape::Vec(shapes) => shapes.iter().for_each(|s| texts_of(s, out)),
            _ => {}
        }
    }

    /// Draws the window once, with no screen, and returns every text it
    /// drew.
    fn drawn(model: &Model, view: &mut View) -> Vec<String> {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0))),
            ..egui::RawInput::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            draw(ui, model, view);
        });
        // No screen takes the font's texture.
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            texts_of(&clipped.shape, &mut texts);
        }
        texts
    }

    fn has(texts: &[String], part: &str) -> bool {
        texts.iter().any(|t| t.contains(part))
    }

    fn player(raw: i64) -> pb::EntityId {
        pb::EntityId {
            space: pb::IdSpace::Object as i32,
            raw,
        }
    }

    fn member(raw: i64, name: &str) -> pb::PartyMember {
        pb::PartyMember {
            id: Some(player(raw)),
            name: name.to_owned(),
            ..pb::PartyMember::default()
        }
    }

    fn connected() -> Model {
        let mut model = Model::default();
        model.apply(Update::Link(Link::Connected));
        model.apply(Update::Status(pb::Status {
            state: pb::RunState::Running as i32,
            connected: true,
            in_world: true,
            zone: "field".to_owned(),
            position: Some(pb::Position {
                x: 10.0,
                y: 0.0,
                z: 20.0,
            }),
            health: Some(pb::Gauge {
                current: 80,
                max: 200,
            }),
            level: Some(7),
            behaviours: vec!["hunt".to_owned()],
            me: Some(player(1)),
            party: Some(pb::Party {
                id: 3,
                leader: Some(player(1)),
                flags: None,
                members: vec![
                    member(1, "Me"),
                    pb::PartyMember {
                        level: Some(30),
                        health_tenths: Some(8),
                        ..member(9, "Ann")
                    },
                ],
            }),
            invitation: Some(pb::PartyInvitation {
                by: Some(player(12)),
                join: true,
                flags: None,
            }),
            pets: vec![pb::Pet {
                id: Some(player(70)),
                kind: pb::PetKind::Picker as i32,
                name: Some("Bun".to_owned()),
                health: 50,
                level: None,
                item_slot: Some(4),
            }],
            ..pb::Status::default()
        }));
        model.apply(Update::Entities(vec![
            pb::Entity {
                id: Some(pb::EntityId {
                    space: pb::IdSpace::Monster as i32,
                    raw: 5,
                }),
                kind: pb::EntityKind::Monster as i32,
                name: Some("Ghost".to_owned()),
                position: Some(pb::Position {
                    x: 40.0,
                    y: 0.0,
                    z: 60.0,
                }),
                alive: true,
                ..pb::Entity::default()
            },
            pb::Entity {
                id: Some(player(12)),
                kind: pb::EntityKind::Player as i32,
                name: Some("Bob".to_owned()),
                position: Some(pb::Position {
                    x: 10.0,
                    y: 0.0,
                    z: 30.0,
                }),
                alive: true,
                ..pb::Entity::default()
            },
        ]));
        model.apply(Update::Inventory(pb::Inventory {
            slots: vec![pb::InventorySlot {
                slot: 2,
                item_id: 4,
                quantity: 9,
            }],
        }));
        model
    }

    #[test]
    fn before_a_connection_it_asks_for_the_address_and_the_token() {
        let mut view = View::new(
            "127.0.0.1:15780".to_owned(),
            "a-secret-token-0123".to_owned(),
        );
        let texts = drawn(&Model::default(), &mut view);
        assert!(has(&texts, "Connect"), "{texts:?}");
        assert!(has(&texts, "127.0.0.1:15780"));
        // The token is never drawn as it is.
        assert!(!has(&texts, "a-secret-token"), "{texts:?}");
        // Why a connection was lost is said.
        let mut model = Model::default();
        model.apply(Update::Link(Link::Lost("the bot ended".to_owned())));
        assert!(has(&drawn(&model, &mut view), "the bot ended"));
    }

    #[test]
    fn shows_the_character_and_each_page() {
        let model = connected();
        let mut view = View::new("127.0.0.1:15780".to_owned(), String::new());
        let texts = drawn(&model, &mut view);
        for part in [
            "Zone: field",
            "HP 80/200",
            "MP unknown",
            "The bot is running",
            "Stop the bot",
            "Behaviours: hunt",
            "Around (2)",
            "Bag (1)",
            "Ghost",
            "Party (2)",
            "Me (leader)",
            "Ann, level 30, HP 80%",
            "Put out",
            "Leave the party",
            "Bob invites the character to join their party.",
            "Accept",
            "Say",
            "picking pet 'Bun' (object 70), HP 50",
            "Put away",
        ] {
            assert!(has(&texts, part), "{part}: {texts:?}");
        }
        view.page = Page::Around;
        let texts = drawn(&model, &mut view);
        for part in [
            "monster", "Ghost", "50", "Attack", "Walk to", "Bob", "Invite",
        ] {
            assert!(has(&texts, part), "{part}: {texts:?}");
        }
        view.page = Page::Bag;
        let texts = drawn(&model, &mut view);
        assert!(has(&texts, "Use"), "{texts:?}");
        assert!(has(&texts, "Quantity"));
    }

    #[test]
    fn every_settings_page_renders_without_revealing_credentials() {
        let mut view = View::new("127.0.0.1:15780".to_owned(), "secret-value".to_owned());
        let model = connected();
        for &(section, title) in Section::ALL {
            view.page = Page::Settings(section);
            let texts = drawn(&model, &mut view);
            assert!(has(&texts, title), "{texts:?}");
            assert!(has(&texts, "Open"), "{texts:?}");
            assert!(!has(&texts, "secret-value"));
        }
    }

    #[test]
    fn a_point_of_the_map_and_of_the_screen_are_each_other() {
        let me = pb::Position {
            x: 100.0,
            y: 7.0,
            z: -50.0,
        };
        let middle = Pos2::new(400.0, 300.0);
        // Two pixels a unit: 20 pixels right and 10 up is 10 east, 5 north.
        let at = map_point(me, middle, 2.0, Pos2::new(420.0, 290.0));
        assert_eq!((at.x, at.y, at.z), (110.0, 7.0, -45.0));
        assert_eq!(screen_point(me, middle, 2.0, at), Pos2::new(420.0, 290.0));
    }
}
