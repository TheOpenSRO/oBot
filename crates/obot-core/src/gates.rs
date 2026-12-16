//! Teleports on the way: a town's gate, a ferry, an airship, when one is
//! quicker than walking.
//!
//! The network is the game's own tables (`teleportdata.txt` and
//! `teleportlink.txt`), read from the player's game files and handed to
//! the engine in the minimap's coordinates ([`crate::place`]): for each
//! point, where a character stands to use it and where one arrives at it;
//! for each link, its fee and the levels it takes.
//!
//! The plan is the quickest of walking straight there and every chain of
//! walks and teleports, by an estimate: a walk takes its straight length,
//! [`WINDING`] times, at the character's speed, and a teleport
//! [`TELEPORT_SECONDS`]. A teleport is taken only when it saves
//! [`MIN_SAVING`] or more. These are oBot's own estimates, not the game's.
//!
//! A plan never comes back to a point it left: such a round trip goes
//! nowhere. With no walk to the goal, the next teleport must land
//! closer to the goal. Only that hop is taken before planning again.
//!
//! Which links a character may use follows OpenSRO's server
//! (`server/internal/teleport/rules.go`): a level range is checked; below
//! level [`FEE_FROM_LEVEL`] nothing is charged, from it the fee must be in
//! hand; a link that asks for an item or a job state (rule types 4, 5 and
//! 6) is never planned.

use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::rc::Rc;

use crate::place::GAME_UNIT;

/// How much longer than its straight line a walk is taken to be. oBot's
/// own estimate.
pub const WINDING: f32 = 1.3;

/// How long a teleport is taken to take, its loading screen included.
/// oBot's own estimate.
pub const TELEPORT_SECONDS: f32 = 20.0;

/// How much quicker a plan with a teleport must be than walking. oBot's
/// own choice.
pub const MIN_SAVING: f32 = 30.0;

/// How many plans that come back to a point they left are thrown away for
/// the next best before none is planned. oBot's own choice.
const ROUND_TRIPS: usize = 16;

/// The level from which a link's fee is charged: below it, none
/// (OpenSRO's `teleport.FeeWaiverLevel`).
pub const FEE_FROM_LEVEL: u32 = 21;

/// A point of the network, in the minimap's X and Y.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GatePoint {
    /// Its id in `teleportdata.txt`.
    pub id: u16,
    /// Where a character stands to use a link from it.
    pub stand: (f32, f32),
    /// Where a teleport to it puts a character.
    pub arrive: (f32, f32),
}

/// A link of the network: from a point to a point.
#[derive(Debug, Clone, PartialEq)]
pub struct GateLink {
    /// The point it is used at.
    pub from: u16,
    /// The point it leads to.
    pub to: u16,
    /// Its fee in gold, from level [`FEE_FROM_LEVEL`].
    pub fee: u64,
    /// The levels it takes, lowest and highest, when it says.
    pub levels: Option<(u32, u32)>,
}

#[derive(Debug, Default)]
struct Network {
    points: Vec<GatePoint>,
    links: Vec<GateLink>,
}

/// The teleport network, shared.
#[derive(Debug, Clone, Default)]
pub struct Gates(Rc<Network>);

/// The first teleport of a plan.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hop {
    /// The point to use it at.
    pub gate: u16,
    /// The point it leads to.
    pub to: u16,
    /// Where to stand to use it, in the minimap's X and Y.
    pub stand: (f32, f32),
    /// How many seconds the plan is taken to save over walking.
    pub saves: f32,
}

/// What the character is, for the links' rules.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Traveller {
    /// Its speed, in the world's units a second.
    pub speed: f32,
    /// Its level, when known.
    pub level: Option<u32>,
    /// Its gold, when known.
    pub gold: Option<u64>,
}

/// How a plan weighs the walk from its start to its goal.
#[derive(Debug, Clone, Copy, PartialEq)]
enum There {
    /// By the distance.
    Guessed,
    /// As known to take these seconds.
    Takes(f32),
    /// Not at all: no walk leads there.
    NoWalk,
}

/// A plan: its first teleport and the links it takes in order.
struct Planned {
    hop: Hop,
    chain: Vec<(u16, u16)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Open {
    cost: f32,
    node: usize,
}

impl Eq for Open {}

impl Ord for Open {
    fn cmp(&self, other: &Self) -> Ordering {
        other.cost.total_cmp(&self.cost)
    }
}

impl PartialOrd for Open {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn distance(a: (f32, f32), b: (f32, f32)) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

impl Gates {
    /// The network of these points and links. A link whose ends are not
    /// both among the points is left out.
    pub fn new(points: Vec<GatePoint>, links: Vec<GateLink>) -> Self {
        let known = |id: u16| points.iter().any(|p| p.id == id);
        let links = links
            .into_iter()
            .filter(|l| known(l.from) && known(l.to) && l.from != l.to)
            .collect();
        Gates(Rc::new(Network { points, links }))
    }

    /// After a successful jump neither end can be visited again.
    /// A connecting departure at the arrival point is still possible.
    pub(crate) fn exclude_visited(&self, hop: Hop, excluded: &mut Vec<(u16, u16)>) {
        for link in &self.0.links {
            if link.from == hop.gate || link.to == hop.gate || link.to == hop.to {
                excluded.push((link.from, link.to));
            }
        }
    }

    /// Whether the network has no link.
    pub fn is_empty(&self) -> bool {
        self.0.links.is_empty()
    }

    /// How many links it has.
    pub fn len(&self) -> usize {
        self.0.links.len()
    }

    fn point(&self, id: u16) -> Option<&GatePoint> {
        self.0.points.iter().find(|p| p.id == id)
    }

    /// Whether the character may take `link`. A level or gold not known
    /// does not keep it out: the server says, and a link it refuses is left
    /// out of the order (`crate::Travel`).
    fn usable(link: &GateLink, who: &Traveller) -> bool {
        if let (Some((low, high)), Some(level)) = (link.levels, who.level) {
            if !(low..=high).contains(&level) {
                return false;
            }
        }
        match (who.level, who.gold) {
            (Some(level), _) if level < FEE_FROM_LEVEL => true,
            (_, Some(gold)) => link.fee == 0 || gold >= link.fee,
            (_, None) => true,
        }
    }

    /// The first teleport of the quickest plan from `from` to `to`, both in
    /// the minimap's X and Y, leaving out the links in `left_out`; `None`
    /// when walking is as quick, or within [`MIN_SAVING`] of it.
    pub fn plan(
        &self,
        from: (f32, f32),
        to: (f32, f32),
        who: &Traveller,
        left_out: &[(u16, u16)],
    ) -> Option<Hop> {
        self.plan_by(from, to, who, left_out, There::Guessed)
    }

    /// [`Gates::plan`], with the walk from `from` to `to` known to take
    /// `seconds`: a way found, at the character's speed. Walking is
    /// otherwise weighed by the distance, and a way around mountains or a
    /// river takes much longer than that.
    pub fn plan_against(
        &self,
        from: (f32, f32),
        to: (f32, f32),
        who: &Traveller,
        left_out: &[(u16, u16)],
        seconds: f32,
    ) -> Option<Hop> {
        self.plan_by(from, to, who, left_out, There::Takes(seconds))
    }

    /// The first teleport of the quickest plan from `from` to `to` that
    /// does not walk from one to the other: for when no walk leads there,
    /// such as over a river a ferry crosses. Walking is weighed by the
    /// distance, so a walk that cannot be made weighs as little as one
    /// that can.
    pub fn plan_across(
        &self,
        from: (f32, f32),
        to: (f32, f32),
        who: &Traveller,
        left_out: &[(u16, u16)],
    ) -> Option<Hop> {
        self.plan_by(from, to, who, left_out, There::NoWalk)
    }

    fn plan_by(
        &self,
        from: (f32, f32),
        to: (f32, f32),
        who: &Traveller,
        left_out: &[(u16, u16)],
        there: There,
    ) -> Option<Hop> {
        // A walk whose time is no number is weighed by the distance.
        let there = match there {
            There::Takes(seconds) if !seconds.is_finite() => There::Guessed,
            there => there,
        };
        let mut out = left_out.to_vec();
        for _ in 0..ROUND_TRIPS {
            let plan = self.plan_once(from, to, who, &out, there)?;
            // A link back to a point the plan left: the next best without.
            let back = plan
                .chain
                .iter()
                .enumerate()
                .find(|(i, link)| plan.chain[..*i].iter().any(|left| left.0 == link.1));
            if let Some((_, link)) = back {
                out.push(*link);
                continue;
            }
            return Some(plan.hop);
        }
        None
    }

    fn plan_once(
        &self,
        from: (f32, f32),
        to: (f32, f32),
        who: &Traveller,
        left_out: &[(u16, u16)],
        there: There,
    ) -> Option<Planned> {
        let walk_there = there != There::NoWalk;
        if who.speed <= 0.0 || self.is_empty() {
            return None;
        }
        let walk = |a: (f32, f32), b: (f32, f32)| distance(a, b) * GAME_UNIT * WINDING / who.speed;
        let links: Vec<&GateLink> = self
            .0
            .links
            .iter()
            .filter(|l| !left_out.contains(&(l.from, l.to)) && Self::usable(l, who))
            .collect();
        if links.is_empty() {
            return None;
        }
        // Nodes: 0 the start, 1 the goal, then a node to stand at for each
        // link's start and one to arrive at for each link's end.
        let mut places: Vec<(f32, f32)> = vec![from, to];
        let mut stand_of = Vec::new();
        let mut arrive_of = Vec::new();
        let mut node_of = |id: u16, at: (f32, f32), list: &mut Vec<(u16, usize)>| {
            if let Some((_, n)) = list.iter().find(|(p, _)| *p == id) {
                return *n;
            }
            places.push(at);
            list.push((id, places.len() - 1));
            places.len() - 1
        };
        let mut jumps: Vec<(usize, usize, usize)> = Vec::new(); // (from node, to node, link)
        for (k, link) in links.iter().enumerate() {
            let (Some(a), Some(b)) = (self.point(link.from), self.point(link.to)) else {
                continue;
            };
            let s = node_of(a.id, a.stand, &mut stand_of);
            let d = node_of(b.id, b.arrive, &mut arrive_of);
            jumps.push((s, d, k));
        }
        let n = places.len();
        // Unless the walk there is guessed, every place twice: before a
        // teleport and after one. Before one, the goal is reached only by
        // the walk there as known; after one, by walking as guessed.
        let layers = if there == There::Guessed { 1 } else { 2 };
        let mut cost = vec![f32::INFINITY; layers * n];
        let mut before: Vec<Option<(usize, Option<usize>)>> = vec![None; layers * n];
        let mut done = vec![false; layers * n];
        let mut open = BinaryHeap::from([Open { cost: 0.0, node: 0 }]);
        cost[0] = 0.0;
        while let Some(Open { cost: c, node }) = open.pop() {
            if done[node] {
                continue;
            }
            done[node] = true;
            let (layer, place) = (node / n, node % n);
            if place == 1 {
                continue;
            }
            let mut relax =
                |next: usize, extra: f32, link: Option<usize>, open: &mut BinaryHeap<Open>| {
                    let reached = c + extra;
                    if reached < cost[next] {
                        cost[next] = reached;
                        before[next] = Some((node, link));
                        open.push(Open {
                            cost: reached,
                            node: next,
                        });
                    }
                };
            for next in 1..n {
                let id = layer * n + next;
                if next == place || done[id] {
                    continue;
                }
                let seconds = match (there, layer, next) {
                    (There::Guessed, _, _) | (_, 1, _) => walk(places[place], places[next]),
                    (There::Takes(seconds), 0, 1) if place == 0 => seconds,
                    (_, 0, 1) => continue,
                    _ => walk(places[place], places[next]),
                };
                relax(id, seconds, None, &mut open);
            }
            let after = (layer + 1).min(layers - 1) * n;
            for (s, d, k) in &jumps {
                if *s != place || done[after + d] {
                    continue;
                }
                // Exclude the first jump here, before choosing the cheapest
                // plan: a later hop must not disguise a detour on this one.
                if there == There::NoWalk
                    && layer == 0
                    && distance(places[*d], to) >= distance(from, to)
                {
                    continue;
                }
                relax(after + d, TELEPORT_SECONDS, Some(*k), &mut open);
            }
        }
        let goal = (0..layers)
            .map(|layer| layer * n + 1)
            .min_by(|a, b| cost[*a].total_cmp(&cost[*b]))?;
        let direct = match there {
            There::Takes(seconds) => seconds,
            _ => walk(from, to),
        };
        let saves = direct - cost[goal];
        // A saving that is no number is none.
        if !cost[goal].is_finite() || (walk_there && (saves.is_nan() || saves < MIN_SAVING)) {
            return None;
        }
        // The teleports on the way, back from the goal.
        let mut chain = Vec::new();
        let mut at = goal;
        while let Some((prev, link)) = before[at] {
            if let Some(k) = link {
                chain.push((links[k].from, links[k].to));
            }
            at = prev;
        }
        chain.reverse();
        let (first, to_point) = *chain.first()?;
        let gate = self.point(first)?;
        Some(Planned {
            hop: Hop {
                gate: first,
                to: to_point,
                stand: gate.stand,
                saves,
            },
            chain,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two towns 2,000 of the minimap's units apart, a gate in each.
    fn towns(fee: u64, levels: Option<(u32, u32)>) -> Gates {
        Gates::new(
            vec![
                GatePoint {
                    id: 1,
                    stand: (0.0, 0.0),
                    arrive: (5.0, 0.0),
                },
                GatePoint {
                    id: 2,
                    stand: (2000.0, 0.0),
                    arrive: (2005.0, 0.0),
                },
            ],
            vec![
                GateLink {
                    from: 1,
                    to: 2,
                    fee,
                    levels,
                },
                GateLink {
                    from: 2,
                    to: 1,
                    fee,
                    levels,
                },
            ],
        )
    }

    fn who(level: u32, gold: u64) -> Traveller {
        Traveller {
            speed: 50.0,
            level: Some(level),
            gold: Some(gold),
        }
    }

    #[test]
    fn takes_the_gate_to_a_far_town_and_walks_near_ones() {
        let gates = towns(5000, None);
        let hop = gates
            .plan((50.0, 0.0), (2100.0, 0.0), &who(30, 10_000), &[])
            .unwrap();
        assert_eq!((hop.gate, hop.to, hop.stand), (1, 2, (0.0, 0.0)));
        assert!(hop.saves > 400.0, "{hop:?}");
        // Near the goal already: walking it is quicker.
        assert_eq!(
            gates.plan((1900.0, 0.0), (2100.0, 0.0), &who(30, 10_000), &[]),
            None
        );
        // From the far town back.
        let back = gates
            .plan((2050.0, 0.0), (10.0, 0.0), &who(30, 10_000), &[])
            .unwrap();
        assert_eq!((back.gate, back.to), (2, 1));
    }

    #[test]
    fn keeps_to_the_links_rules_and_what_is_left_out() {
        let gates = towns(5000, None);
        // No gold for the fee from level 21; below it the fee is waived.
        assert_eq!(
            gates.plan((50.0, 0.0), (2100.0, 0.0), &who(30, 100), &[]),
            None
        );
        assert!(gates
            .plan((50.0, 0.0), (2100.0, 0.0), &who(20, 0), &[])
            .is_some());
        // A level range.
        let ranged = towns(0, Some((90, 110)));
        assert_eq!(
            ranged.plan((50.0, 0.0), (2100.0, 0.0), &who(30, 0), &[]),
            None
        );
        assert!(ranged
            .plan((50.0, 0.0), (2100.0, 0.0), &who(95, 0), &[])
            .is_some());
        // A level or gold not known keeps no link out: the server says.
        let unknown = Traveller {
            speed: 50.0,
            level: None,
            gold: None,
        };
        assert!(ranged
            .plan((50.0, 0.0), (2100.0, 0.0), &unknown, &[])
            .is_some());
        assert!(gates
            .plan((50.0, 0.0), (2100.0, 0.0), &unknown, &[])
            .is_some());
        // A link left out is not planned.
        assert_eq!(
            gates.plan((50.0, 0.0), (2100.0, 0.0), &who(30, 10_000), &[(1, 2)]),
            None
        );
    }

    #[test]
    fn weighs_a_walk_found_long_against_the_teleports() {
        let gates = ferry();
        let near = ((900.0, 0.0), (1100.0, 0.0));
        // Guessed by the distance, walking is quicker; the way found goes
        // around for twenty minutes, and the ferry is.
        assert_eq!(gates.plan(near.0, near.1, &who(30, 0), &[]), None);
        let hop = gates
            .plan_against(near.0, near.1, &who(30, 0), &[], 1200.0)
            .unwrap();
        assert_eq!((hop.gate, hop.to), (1, 2));
        // A way found as short as guessed: walking.
        assert_eq!(
            gates.plan_against(near.0, near.1, &who(30, 0), &[], 60.0),
            None
        );
    }

    /// A river from north to south at x 1000, a ferry over it: its west
    /// stand 300 south of the road, its east one as far north of it.
    fn ferry() -> Gates {
        let l = |from, to| GateLink {
            from,
            to,
            fee: 0,
            levels: None,
        };
        Gates::new(
            vec![
                GatePoint {
                    id: 1,
                    stand: (950.0, -300.0),
                    arrive: (950.0, -300.0),
                },
                GatePoint {
                    id: 2,
                    stand: (1050.0, 300.0),
                    arrive: (1050.0, 300.0),
                },
            ],
            vec![l(1, 2), l(2, 1)],
        )
    }

    #[test]
    fn takes_a_teleport_where_no_walk_leads() {
        let gates = ferry();
        // By the distance walking over is quicker; with no walk there, the
        // ferry.
        let over = ((700.0, 0.0), (1100.0, 0.0));
        // From nearer the river even this ferry would land farther away.
        assert_eq!(
            gates.plan_across((900.0, 0.0), over.1, &who(30, 0), &[]),
            None
        );
        assert_eq!(gates.plan(over.0, over.1, &who(30, 0), &[]), None);
        let hop = gates.plan_across(over.0, over.1, &who(30, 0), &[]).unwrap();
        assert_eq!((hop.gate, hop.to), (1, 2));
        // None to take: none.
        assert_eq!(
            gates.plan_across(over.0, over.1, &who(30, 0), &[(1, 2), (2, 1)]),
            None
        );
    }

    #[test]
    fn a_later_connection_cannot_disguise_a_jump_away_from_the_goal() {
        let point = |id, x| GatePoint {
            id,
            stand: (x, 0.0),
            arrive: (x, 0.0),
        };
        let link = |from, to| GateLink {
            from,
            to,
            fee: 0,
            levels: None,
        };
        let gates = Gates::new(
            vec![
                point(1, 0.0),
                point(2, -1000.0),
                point(3, 1500.0),
                point(4, 800.0),
            ],
            vec![link(1, 2), link(2, 3), link(1, 4), link(4, 1)],
        );
        // The two jumps would arrive right at the goal. Only the first
        // would actually be taken, and that would take us farther away.
        let who = who(30, 0);
        let hop = gates
            .plan_across((0.0, 0.0), (1500.0, 0.0), &who, &[])
            .unwrap();
        assert_eq!((hop.gate, hop.to), (1, 4));
        let mut excluded = Vec::new();
        gates.exclude_visited(hop, &mut excluded);
        // Even a plan with a known long walk cannot return to point 1.
        assert!(excluded.contains(&(4, 1)));
        assert!(excluded.contains(&(1, 2)));
        assert!(!excluded.contains(&(2, 3)));
    }

    #[test]
    fn never_plans_a_round_trip_back_to_where_it_stands() {
        // Beside the far town's gate, a short walk from the goal, and no
        // walk there: the gate to the other town and back is no plan, and
        // neither is the other town, fifteen times as far from the goal.
        let gates = towns(0, None);
        let near = ((2010.0, 0.0), (2140.0, 0.0));
        assert_eq!(gates.plan_across(near.0, near.1, &who(30, 0), &[]), None);
    }

    #[test]
    fn a_walk_whose_time_is_no_number_is_weighed_by_the_distance() {
        let gates = towns(0, None);
        let near = ((1900.0, 0.0), (2100.0, 0.0));
        for seconds in [f32::NAN, f32::INFINITY] {
            assert_eq!(
                gates.plan_against(near.0, near.1, &who(30, 0), &[], seconds),
                None
            );
        }
        let far = ((50.0, 0.0), (2100.0, 0.0));
        let hop = gates
            .plan_against(far.0, far.1, &who(30, 0), &[], f32::NAN)
            .unwrap();
        assert_eq!((hop.gate, hop.to), (1, 2));
    }

    #[test]
    fn plans_the_first_of_two_teleports() {
        // A, B and C in a row, 2,000 apart; links A to B and B to C only.
        let p = |id, x: f32| GatePoint {
            id,
            stand: (x, 0.0),
            arrive: (x, 10.0),
        };
        let l = |from, to| GateLink {
            from,
            to,
            fee: 0,
            levels: None,
        };
        let gates = Gates::new(
            vec![p(1, 0.0), p(2, 2000.0), p(3, 4000.0)],
            vec![l(1, 2), l(2, 3)],
        );
        let hop = gates
            .plan((0.0, 5.0), (4000.0, 20.0), &who(30, 0), &[])
            .unwrap();
        assert_eq!((hop.gate, hop.to), (1, 2));
        // A link to an unknown point is left out.
        let broken = Gates::new(vec![p(1, 0.0)], vec![l(1, 9)]);
        assert!(broken.is_empty());
    }
}
