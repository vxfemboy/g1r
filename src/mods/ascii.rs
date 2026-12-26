// mods/ascii.rs
use crate::Config;
use rand::Rng;
use std::error::Error;
use std::fs;
use std::io;
use std::path::Path;
use tokio::fs::File;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::time::{self, Duration};

const CHUNK_SIZE: usize = 4096;

async fn is_long_art(reader: impl AsyncBufRead + Unpin) -> bool {
    let mut lines = reader.lines();
    for _ in 0..=500 {
        // The send pass reports read errors after delivering any valid prefix.
        if !matches!(lines.next_line().await, Ok(Some(_))) {
            return false;
        }
    }
    true
}

async fn send_ansi_art<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    file_path: &str,
    pump_delay: u64,
    channel: &str,
) -> Result<(), Box<dyn Error>> {
    let mut pump_delay = Duration::from_millis(pump_delay);
    if pump_delay < Duration::from_millis(100)
        && is_long_art(BufReader::new(File::open(file_path).await?)).await
    {
        pump_delay = Duration::from_millis(100);
    }
    let file = File::open(file_path).await?;
    let reader = BufReader::new(file);
    let mut lines = reader.lines();

    while let Some(line) = lines.next_line().await? {
        if line.len() > CHUNK_SIZE {
            for chunk in line.as_bytes().chunks(CHUNK_SIZE) {
                writer
                    .write_all(
                        format!(
                            "PRIVMSG {} :{}\r\n",
                            channel,
                            String::from_utf8_lossy(chunk)
                        )
                        .as_bytes(),
                    )
                    .await?;
                writer.flush().await?;
                time::sleep(pump_delay).await;
            }
        } else {
            writer
                .write_all(format!("PRIVMSG {} :{}\r\n", channel, line).as_bytes())
                .await?;
            writer.flush().await?;
            time::sleep(pump_delay).await;
        }
    }
    Ok(())
}

fn select_random_file(dir: &str) -> Option<String> {
    let files = fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            if path.is_file() {
                path.to_str().map(ToString::to_string)
            } else {
                None
            }
        })
        .collect::<Vec<String>>();

    if files.is_empty() {
        None
    } else {
        let mut rng = rand::thread_rng();
        let index = rng.gen_range(0..files.len());
        files.get(index).cloned()
    }
}

pub async fn handle_ascii_command<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    config: &Config,
    command: &str,
    channel: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let parts: Vec<&str> = command.split_whitespace().collect();
    let command_type = parts.get(1).unwrap_or(&"");

    if *command_type == "random" && parts.len() == 2 {
        handle_random(writer, config, channel).await?;
    } else if *command_type == "list" {
        handle_list(writer, config, channel, Some(parts.get(2).unwrap_or(&""))).await?;
    } else {
        handle_specific_file(writer, config, channel, &parts).await?;
    }

    Ok(())
}

async fn handle_random<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    config: &Config,
    channel: &str,
) -> Result<(), Box<dyn Error>> {
    if let Some(dir) = config.ascii_art.as_ref() {
        if let Some(random_file) = select_random_file(dir) {
            send_ansi_art(writer, &random_file, config.pump_delay, channel).await?;
        } else {
            writer
                .write_all(format!("PRIVMSG {} :No files found\r\n", channel).as_bytes())
                .await?;
        }
    }
    Ok(())
}

fn list_entries(dir: &Path) -> io::Result<String> {
    let entries = fs::read_dir(dir)?.flatten();
    let mut listing = String::new();
    for (index, entry) in entries.enumerate() {
        let is_dir = match entry.file_type() {
            Ok(kind) if !kind.is_symlink() => kind.is_dir(),
            _ => entry.path().is_dir(),
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if index != 0 {
            listing.push_str(", ");
        }
        if is_dir {
            listing.push_str(&name);
            listing.push('/');
        } else {
            listing.push_str(name.strip_suffix(".txt").unwrap_or(&name));
        }
    }
    Ok(listing)
}

async fn handle_list<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    config: &Config,
    channel: &str,
    parts: Option<&str>,
) -> Result<(), Box<dyn Error>> {
    let base_dir = config
        .ascii_art
        .clone()
        .unwrap_or_else(|| "ascii_art".to_string());

    let dir = if let Some(subdir) = parts {
        format!("{}/{}", base_dir, subdir)
    } else {
        base_dir
    };

    let entries = list_entries(Path::new(&dir)).map_err(|_| "Failed to read directory")?;

    if entries.is_empty() {
        writer
            .write_all(format!("PRIVMSG {} :No files or directories found\r\n", channel).as_bytes())
            .await?;
    } else {
        writer
            .write_all(format!("PRIVMSG {} :{}\r\n", channel, entries).as_bytes())
            .await?;
    }

    Ok(())
}

async fn handle_specific_file<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    config: &Config,
    channel: &str,
    parts: &[&str],
) -> Result<(), Box<dyn Error>> {
    println!("{:?}", parts);
    let file_name = if parts.len() > 2 {
        parts[1..].join(" ").replace(' ', "/")
    } else {
        parts.get(1).unwrap_or(&"").to_string()
    };
    println!("{:?}", file_name);

    let file_path = format!(
        "{}/{}.txt",
        config
            .ascii_art
            .clone()
            .unwrap_or_else(|| "ascii_art".to_string()),
        file_name
    );
    println!("{:?}", file_path);

    send_ansi_art(writer, &file_path, config.pump_delay, channel).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::process;

    #[tokio::test]
    async fn preflight_stops_after_501_valid_lines() {
        let mut art = b"x\r\n".repeat(500);
        assert!(!is_long_art(&art[..]).await, "500 lines keep the set delay");
        art.push(0xff);
        assert!(!is_long_art(&art[..]).await, "invalid data is not a line");
        art.pop();
        art.extend_from_slice("猫\ntail".as_bytes());
        let mut input = &art[..];
        assert!(is_long_art(&mut input).await, "line 501 triggers the delay");
        assert_eq!(input, b"tail", "preflight should leave the rest unread");
    }

    #[test]
    fn lists_art_and_directories() -> io::Result<()> {
        let dir = env::temp_dir().join(format!("g1r-list-{}", process::id()));
        fs::create_dir(&dir)?;
        assert_eq!(
            list_entries(&dir)?,
            "",
            "empty directory should have no entries"
        );
        fs::write(dir.join("cat.txt"), b"")?;
        fs::write(dir.join("dog.ans"), b"")?;
        fs::create_dir(dir.join("art.txt"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink("art.txt", dir.join("link"))?;
            symlink("missing", dir.join("broken.txt"))?;
        }

        let listing = list_entries(&dir)?;
        fs::remove_dir_all(&dir)?;
        let mut names: Vec<_> = listing.split(", ").collect();
        names.sort_unstable();
        #[cfg(unix)]
        let expected = ["art.txt/", "broken", "cat", "dog.ans", "link/"];
        #[cfg(not(unix))]
        let expected = ["art.txt/", "cat", "dog.ans"];
        assert_eq!(names, expected, "names should reflect the target file type");
        assert_eq!(
            list_entries(&dir).expect_err("removed directory").kind(),
            io::ErrorKind::NotFound,
            "missing directory should return the filesystem error"
        );
        Ok(())
    }
}
