//! What the system tells of the process. Only Linux does so here: elsewhere all is `None`.

fn read(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Time of all threads on a processor since the start.
pub fn cpu_millis() -> Option<u64> {
    let stat = read("/proc/self/stat")?;
    // The name before may hold anything; after it `utime` and `stime` are the 12th and 13th.
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace().skip(11);
    let ticks = fields.next()?.parse::<u64>().ok()? + fields.next()?.parse::<u64>().ok()?;
    // Linux counts these in hundredths of a second on all we run on.
    Some(ticks * 10)
}

pub fn threads() -> Option<u64> {
    let status = read("/proc/self/status")?;
    let threads = status
        .lines()
        .find_map(|line| line.strip_prefix("Threads:"));
    threads?.trim().parse().ok()
}

/// Open files and sockets.
pub fn descriptors() -> Option<u64> {
    Some(std::fs::read_dir("/proc/self/fd").ok()?.count() as u64)
}

pub fn load() -> Option<String> {
    let load = read("/proc/loadavg")?;
    Some(load.split(' ').take(3).collect::<Vec<_>>().join(" "))
}
