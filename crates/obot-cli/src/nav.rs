//! `obot nav`: find a way between two points over the map of the
//! player's own game files.

use std::time::Instant;

use obot_app::map::{MapFiles, Pathfinder};

use crate::offset;

/// Finds a way and prints its points.
pub(crate) fn nav(args: &[String]) -> Result<(), String> {
    let (mut data, mut map, mut frame, mut from, mut to, mut height) =
        (None, None, None, None, None, None);
    let straight = args.iter().any(|a| a == "--straight");
    let mut it = args.iter().filter(|a| *a != "--straight");
    while let Some(flag) = it.next() {
        let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--data" => data = Some(value.clone()),
            "--map" => map = Some(value.clone()),
            "--frame" => frame = Some(value.clone()),
            "--from" => from = Some(offset(flag, value)?),
            "--to" => to = Some(offset(flag, value)?),
            "--height" => {
                height = Some(
                    value
                        .parse::<f32>()
                        .ok()
                        .filter(|h| h.is_finite())
                        .ok_or_else(|| format!("--height takes a number, not '{value}'"))?,
                );
            }
            other => return Err(format!("unknown option '{other}'")),
        }
    }
    let (Some(data), Some(frame), Some(from), Some(to)) = (data, frame, from, to) else {
        return Err("nav needs --data, --frame, --from and --to".to_owned());
    };
    let files = MapFiles::open(&data, map.as_deref(), &[])?;
    println!(
        "your game files list {} kind(s) of object on the map",
        files.object_kinds()
    );
    let mut finder = Pathfinder::new(files);
    if straight {
        let end = finder
            .walk(&frame, from, height, to)
            .ok_or("--frame takes a region as the game tells it, such as 97/168")?;
        println!(
            "a straight walk ends at {:.2}, {:.2}, {:.2}: {}{}",
            end.x,
            end.y,
            end.z,
            if end.blocked { "stopped" } else { "free" },
            if end.checked {
                ""
            } else {
                ", over ground your game files have no map of"
            }
        );
        return Ok(());
    }
    let began = Instant::now();
    let found = finder.find(&frame, from, height, to);
    let (regions, meshes) = finder.read();
    println!(
        "read {regions} region(s) and {meshes} object mesh(es) from your game files, in {:.1} s",
        began.elapsed().as_secs_f32()
    );
    match found {
        Ok(way) => {
            println!("a way of {} point(s):", way.len());
            for (x, z) in &way {
                println!("  {x:.1}, {z:.1}");
            }
            Ok(())
        }
        Err(obot_nav_error) => Err(match obot_nav_error {
            obot_app::map::NoPath::UnknownRegion => {
                "an end of the way lies where your game files have no map, or the frame is not one"
                    .to_owned()
            }
            obot_app::map::NoPath::NotFound => "no way was found".to_owned(),
        }),
    }
}
