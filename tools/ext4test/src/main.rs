// ext4test - runs src/ext4.rs on Windows against disks in memory.
//   cargo run                 random work + power cuts, each result checked
//   cargo run make FILE MB    write a test disk to FILE (to check it with the real e2fsck)
//   cargo run show FILE       list what is on an ext4 disk made by Linux
extern crate alloc;
#[path = "../../../src/ext4.rs"]
#[allow(dead_code)]
mod ext4;

use ext4::*;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

// A disk that remembers which writes have not been flushed. A power cut keeps any mix of those sectors.
struct Disk {
    data: Vec<u8>,
    waiting: Vec<(u64, Vec<u8>)>, // sector writes since the last flush, in order (already visible in data)
    before: HashMap<u64, Vec<u8>>, // what those sectors held at the last flush
    left: Option<usize>,           // sectors that can still be written before the power goes
    dead: bool,
    writes: usize,
}
#[derive(Clone)]
struct Mem(Rc<RefCell<Disk>>);
impl Mem {
    fn new(data: Vec<u8>) -> Mem {
        Mem(Rc::new(RefCell::new(Disk { data, waiting: vec![], before: HashMap::new(), left: None, dead: false, writes: 0 })))
    }
    fn after_cut(&self, rng: &mut Rng) -> Vec<u8> {
        let d = self.0.borrow();
        let mut data = d.data.clone();
        for (s, old) in &d.before {
            data[*s as usize * 512..][..512].copy_from_slice(old);
        }
        let keep = [0, 30, 50, 90, 100][rng.below(5)];
        for (s, new) in &d.waiting {
            if rng.below(100) < keep {
                data[*s as usize * 512..][..512].copy_from_slice(new);
            }
        }
        data
    }
}
impl Device for Mem {
    fn read(&self, sector: u64, out: &mut [u8]) -> Result<(), Error> {
        let d = self.0.borrow();
        let at = sector as usize * 512;
        out.copy_from_slice(d.data.get(at..at + out.len()).ok_or(Error::Io)?);
        Ok(())
    }
    fn write(&self, sector: u64, data: &[u8]) -> Result<(), Error> {
        assert!(data.len() % 512 == 0);
        let d = &mut *self.0.borrow_mut();
        for (i, part) in data.chunks(512).enumerate() {
            if d.dead || d.left == Some(0) {
                d.dead = true;
                return Err(Error::Io);
            }
            d.left = d.left.map(|n| n - 1);
            d.writes += 1;
            let s = sector + i as u64;
            let at = s as usize * 512;
            if at + 512 > d.data.len() {
                return Err(Error::Io);
            }
            if d.left.is_some() {
                d.before.entry(s).or_insert_with(|| d.data[at..at + 512].to_vec());
                d.waiting.push((s, part.to_vec()));
            }
            d.data[at..at + 512].copy_from_slice(part);
        }
        Ok(())
    }
    fn flush(&self) -> Result<(), Error> {
        let mut d = self.0.borrow_mut();
        if d.dead {
            return Err(Error::Io);
        }
        d.waiting.clear();
        d.before.clear();
        Ok(())
    }
}

#[derive(Clone, PartialEq, Debug)]
enum Node {
    File(Rc<Vec<u8>>, u32), // contents, a number that is the same for two names of one file
    Dir,
    Link(String),
    Special(u16), // a named pipe or a socket: only a name and an inode without blocks
}
type Tree = BTreeMap<String, Node>;

fn snapshot(v: &mut Volume<Mem>) -> Result<Tree, Error> {
    let mut out = Tree::new();
    let mut todo = vec![(String::new(), ROOT)];
    while let Some((path, dir)) = todo.pop() {
        for (name, ino) in v.list(dir)? {
            let full = format!("{path}/{name}");
            let a = v.attr(ino)?;
            let node = match a.mode & KIND {
                DIR => {
                    todo.push((full.clone(), ino));
                    Node::Dir
                }
                LINK => Node::Link(String::from_utf8(v.read_file(ino)?).unwrap()),
                FILE => Node::File(Rc::new(v.read_file(ino)?), ino),
                kind => Node::Special(kind),
            };
            assert!(out.insert(full, node).is_none(), "the same name twice");
        }
    }
    Ok(out)
}

// our own fsck: every block and inode used exactly once, and all the counts right
fn check(v: &mut Volume<Mem>) {
    let mut inodes = BTreeMap::new();
    v.each_inode(|ino, a, _| { inodes.insert(ino, a); }).unwrap();
    let mut links: BTreeMap<u32, u32> = BTreeMap::new();
    let mut todo = vec![(ROOT, ROOT)];
    let mut seen = BTreeSet::new();
    while let Some((dir, parent)) = todo.pop() {
        assert!(seen.insert(dir), "a folder is in two places");
        *links.entry(dir).or_default() += 1; // .
        *links.entry(parent).or_default() += 1; // ..
        for (_, ino) in v.list(dir).unwrap() {
            if inodes[&ino].mode & KIND == DIR {
                todo.push((ino, dir));
            }
            *links.entry(ino).or_default() += 1;
        }
    }
    let mut blocks = BTreeSet::new();
    for (&ino, a) in &inodes {
        if ino >= 11 || ino == ROOT {
            assert_eq!(links.get(&ino).copied().unwrap_or(0), a.links as u32, "links of inode {ino}");
        }
        if ino >= 11 || ino == ROOT || ino == 8 {
            for e in v.extents(ino).unwrap() {
                (0..e.len as u64).for_each(|i| assert!(blocks.insert(e.start + i), "block {} is used twice", e.start + i));
            }
        }
    }
    v.verify(&blocks);
}

const T: u32 = 1_800_000_000;
fn attr(mode: u16, links: u16, t: u32) -> Attr {
    Attr { mode, uid: 1000, gid: 1000, links, atime: t, mtime: t, ctime: t, ..Attr::default() }
}

// One random change to the disk and to the model.
fn step(v: &mut Volume<Mem>, tree: &mut Tree, ids: &mut BTreeMap<String, u32>, rng: &mut Rng, big: usize) -> Result<(), Error> {
    let t = T + rng.below(1000) as u32;
    let dirs: Vec<String> = std::iter::once(String::new()).chain(tree.iter().filter(|(p, n)| **n == Node::Dir && *p != "/lost+found").map(|(p, _)| p.clone())).collect();
    let files: Vec<String> = tree.iter().filter(|(_, n)| matches!(n, Node::File(..))).map(|(p, _)| p.clone()).collect();
    let dir = dirs[rng.below(dirs.len())].clone();
    let dino = if dir.is_empty() { ROOT } else { ids[&dir] };
    let name = format!("{}{}", ["f", "name-with-more-letters-", "ไฟล์"][rng.below(3)], rng.below(500));
    let path = format!("{dir}/{name}");
    let content = |rng: &mut Rng| {
        let n = [0, 1, 700, 5000, 70_000, big][rng.below(6)];
        let n = rng.below(n + 1);
        let k = rng.next();
        (0..n).map(|i| (i as u64).wrapping_mul(k | 1).to_le_bytes()[3]).collect::<Vec<u8>>()
    };
    let unlink = |v: &mut Volume<Mem>, tree: &mut Tree, ids: &mut BTreeMap<String, u32>, p: &str| -> Result<(), Error> {
        let (d, n) = p.rsplit_once('/').unwrap();
        let ino = ids[p];
        v.remove_entry(if d.is_empty() { ROOT } else { ids[d] }, n)?;
        let mut a = v.attr(ino)?;
        a.links -= 1;
        if a.links == 0 { v.free_inode(ino, t)? } else { v.set_attr(ino, &a)? }
        tree.remove(p);
        ids.remove(p);
        Ok(())
    };
    match rng.below(20) {
        0..=6 if !tree.contains_key(&path) => {
            let data = content(rng);
            let a = attr(FILE | 0o644, 1, t);
            let ino = v.new_inode(dino, &a)?;
            v.write_file(ino, &a, &data)?;
            v.add_entry(dino, &name, ino, a.mode)?;
            tree.insert(path.clone(), Node::File(Rc::new(data), ino));
            ids.insert(path, ino);
        }
        7..=10 if !files.is_empty() => {
            // change part of a file: only those blocks are written, the rest stays where it is
            let p = &files[rng.below(files.len())];
            let ino = ids[p];
            let Node::File(old, _) = tree[p].clone() else { unreachable!() };
            let mut data = (*old).clone();
            match rng.below(4) {
                0 => data.truncate(rng.below(data.len() + 1)),
                1 => data.extend(content(rng)),
                _ => {
                    for _ in 0..rng.below(4) {
                        if !data.is_empty() {
                            let at = rng.below(data.len());
                            let n = rng.below(9000).min(data.len() - at);
                            data[at..at + n].iter_mut().for_each(|b| *b = b.wrapping_add(1));
                        }
                    }
                }
            }
            let bs = v.block_size();
            let blocks = data.len().div_ceil(bs) as u32;
            let mut changed: Vec<core::ops::Range<u32>> = vec![];
            for b in 0..blocks {
                let r = b as usize * bs..((b as usize + 1) * bs).min(data.len());
                let same = old.len().div_ceil(bs) as u32 > b && data[r.clone()] == old[r.start..r.end.min(old.len()).max(r.start)] && (r.end - r.start == bs || r.end <= old.len());
                if !same {
                    match changed.last_mut() {
                        Some(c) if c.end == b => c.end += 1,
                        _ => changed.push(b..b + 1),
                    }
                }
            }
            let ext = v.extents(ino)?;
            let (ext, writes) = v.replace(&ext, &changed, blocks)?;
            for (l, s, n) in writes {
                Volume::write_run(&v.dev, bs, &data, l, s, n)?;
            }
            let mut a = v.attr(ino)?;
            a.size = data.len() as u64;
            a.mtime = t;
            v.set_extents(ino, &a, &ext)?;
            let data = Rc::new(data);
            for n in tree.values_mut() {
                if matches!(n, Node::File(_, i) if *i == ino) {
                    *n = Node::File(data.clone(), ino);
                }
            }
        }
        11 if tree.values().any(|n| matches!(n, Node::Special(_))) => {
            let all: Vec<String> = tree.iter().filter(|(_, n)| matches!(n, Node::Special(_))).map(|(p, _)| p.clone()).collect();
            unlink(v, tree, ids, &all[rng.below(all.len())])?
        }
        11..=12 if !files.is_empty() => unlink(v, tree, ids, &files[rng.below(files.len())].clone())?,
        13..=14 if !tree.contains_key(&path) => {
            let a = attr(DIR | 0o755, 2, t);
            let ino = v.new_inode(dino, &a)?;
            v.init_dir(ino, dino, &a)?;
            v.add_entry(dino, &name, ino, a.mode)?;
            let mut p = v.attr(dino)?;
            p.links += 1;
            v.set_attr(dino, &p)?;
            tree.insert(path.clone(), Node::Dir);
            ids.insert(path, ino);
        }
        15 if !dir.is_empty() && !tree.keys().any(|k| k.starts_with(&format!("{dir}/"))) => {
            let (d, n) = dir.rsplit_once('/').unwrap();
            let up = if d.is_empty() { ROOT } else { ids[d] };
            v.remove_entry(up, n)?;
            v.free_inode(dino, t)?;
            let mut p = v.attr(up)?;
            p.links -= 1;
            v.set_attr(up, &p)?;
            tree.remove(&dir);
            ids.remove(&dir);
        }
        16 if !files.is_empty() && !tree.contains_key(&path) => {
            let p = files[rng.below(files.len())].clone();
            let ino = ids[&p];
            v.add_entry(dino, &name, ino, FILE)?;
            let mut a = v.attr(ino)?;
            a.links += 1;
            v.set_attr(ino, &a)?;
            tree.insert(path.clone(), tree[&p].clone());
            ids.insert(path, ino);
        }
        17 if !tree.contains_key(&path) && rng.below(3) == 0 => {
            let kind = [0x1000, 0xC000][rng.below(2)];
            let a = attr(kind | 0o644, 1, t);
            let ino = v.new_inode(dino, &a)?;
            v.add_entry(dino, &name, ino, a.mode)?;
            assert!(v.extents(ino)?.is_empty());
            tree.insert(path.clone(), Node::Special(kind));
            ids.insert(path, ino);
        }
        17 if !tree.contains_key(&path) => {
            let target = "x".repeat([3, 59, 60, 200][rng.below(4)]);
            let a = attr(LINK | 0o777, 1, t);
            let ino = v.new_inode(dino, &a)?;
            v.write_link(ino, &a, &target)?;
            v.add_entry(dino, &name, ino, a.mode)?;
            tree.insert(path.clone(), Node::Link(target));
            ids.insert(path, ino);
        }
        _ if !tree.contains_key(&path) && dirs.len() > 1 => {
            // move a folder (with everything in it) or a file somewhere else
            let from = if rng.below(2) == 0 || files.is_empty() { dirs[1 + rng.below(dirs.len() - 1)].clone() } else { files[rng.below(files.len())].clone() };
            if dir == from || dir.starts_with(&format!("{from}/")) {
                return Ok(());
            }
            let (d, n) = from.rsplit_once('/').unwrap();
            let up = if d.is_empty() { ROOT } else { ids[d] };
            let ino = ids[&from];
            let is_dir = tree[&from] == Node::Dir;
            v.add_entry(dino, &name, ino, if is_dir { DIR } else { FILE })?;
            v.remove_entry(up, n)?;
            if is_dir && up != dino {
                v.set_parent(ino, dino)?;
                for (i, by) in [(up, -1i16), (dino, 1)] {
                    let mut a = v.attr(i)?;
                    a.links = a.links.wrapping_add_signed(by);
                    v.set_attr(i, &a)?;
                }
            }
            for k in tree.keys().filter(|k| **k == from || k.starts_with(&format!("{from}/"))).cloned().collect::<Vec<_>>() {
                let new = format!("{path}{}", &k[from.len()..]);
                let (n, i) = (tree.remove(&k).unwrap(), ids.remove(&k).unwrap());
                tree.insert(new.clone(), n);
                ids.insert(new, i);
            }
        }
        _ => {}
    }
    Ok(())
}

fn work(size: usize, seed: u64, steps: usize) -> (Mem, Tree) {
    let mut rng = Rng(seed | 1);
    let disk = Mem::new(vec![0xAA; size]);
    let sectors = size as u64 / 512;
    let mut v = Volume::format(disk.clone(), sectors, T, [7; 16], None).unwrap();
    check(&mut v);
    let mut tree = snapshot(&mut v).unwrap();
    let mut ids = BTreeMap::new();
    ids.insert("/lost+found".to_string(), 11);
    let mut full = 0;
    for i in 0..steps {
        match step(&mut v, &mut tree, &mut ids, &mut rng, size / 40) {
            Ok(()) => {}
            Err(Error::Full) => { full += 1; v = Volume::mount(disk.clone(), sectors).unwrap(); tree = snapshot(&mut v).unwrap(); ids = rebuild(&mut v); }
            Err(e) => panic!("{e:?}"),
        }
        if i % 10 == 9 {
            v.commit(T).unwrap();
        }
        if i % 200 == 199 {
            check(&mut v);
            let mut again = Volume::mount(disk.clone(), sectors).unwrap();
            assert!(snapshot(&mut again).unwrap() == tree, "the disk differs from what was written");
        }
    }
    v.commit(T).unwrap();
    check(&mut v);
    println!("  {} MB, seed {seed}: {} names, {} commits, full {full} times, {} MB written", size >> 20, tree.len(), v.commits, disk.0.borrow().writes / 2048);
    (disk, tree)
}

fn rebuild(v: &mut Volume<Mem>) -> BTreeMap<String, u32> {
    let mut out = BTreeMap::new();
    let mut todo = vec![(String::new(), ROOT)];
    while let Some((path, dir)) = todo.pop() {
        for (name, ino) in v.list(dir).unwrap() {
            let full = format!("{path}/{name}");
            if v.attr(ino).unwrap().mode & KIND == DIR {
                todo.push((full.clone(), ino));
            }
            out.insert(full, ino);
        }
    }
    out
}

fn power_cuts(size: usize, rounds: usize, seed: u64) {
    let mut rng = Rng(seed | 1);
    let sectors = size as u64 / 512;
    let disk = Mem::new(vec![0; size]);
    let mut v = Volume::format(disk.clone(), sectors, T, [9; 16], None).unwrap();
    v.set_in_use(true, T).unwrap();
    drop(v);
    let mut data = disk.0.borrow().data.clone();
    let (mut old, mut new, mut mid) = (0, 0, 0);
    for round in 0..rounds {
        let disk = Mem::new(data);
        let mut v = Volume::mount(disk.clone(), sectors).unwrap();
        let mut tree = snapshot(&mut v).unwrap();
        let mut ids = rebuild(&mut v);
        let mut last = tree.clone(); // what the last finished commit holds
        disk.0.borrow_mut().left = Some(rng.below(6000));
        let mut committing = None;
        'work: loop {
            for _ in 0..1 + rng.below(12) {
                match step(&mut v, &mut tree, &mut ids, &mut rng, 60_000) {
                    Ok(()) => {}
                    Err(Error::Full) => break 'work,
                    Err(_) => break 'work,
                }
            }
            committing = Some(tree.clone());
            if v.commit(T).is_err() {
                break;
            }
            last = tree.clone();
            committing = None;
        }
        // power is gone: open what is left
        data = disk.after_cut(&mut rng);
        let after = Mem::new(data.clone());
        let mut v = Volume::mount(after.clone(), sectors).unwrap_or_else(|e| panic!("round {round}: can't open the disk after a power cut: {e:?}"));
        check(&mut v);
        let found = snapshot(&mut v).unwrap();
        if found == last {
            old += 1;
        } else if committing.as_ref() == Some(&found) {
            new += 1;
        } else {
            panic!("round {round}: the disk holds neither the old nor the new files");
        }
        mid += committing.is_some() as usize;
        data = after.0.borrow().data.clone();
        if found.len() > 400 {
            let disk = Mem::new(vec![0; size]);
            Volume::format(disk.clone(), sectors, T, [9; 16], None).unwrap();
            data = disk.0.borrow().data.clone();
        }
    }
    println!("  {} MB: {rounds} power cuts ({mid} in the middle of a commit): {old} times the files before it, {new} times after it, never broken", size >> 20);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        Some("make") => {
            let mb: usize = args[2].parse().unwrap();
            let seed = args.get(3).map_or(5, |s| s.parse().unwrap());
            let (disk, tree) = work(mb << 20, seed, 1500);
            let d = disk.0.borrow();
            std::fs::write(&args[1], &d.data).unwrap();
            println!("{} names", tree.len());
        }
        Some("cuts") => {
            let n = args[1].parse().unwrap();
            let seed = args[2].parse().unwrap();
            power_cuts(8 << 20, n, seed);
            power_cuts(64 << 20, n / 4, seed + 1);
        }
        // a disk whose journal has a finished commit that never reached its place
        Some("cutimage") => {
            let size = 32 << 20;
            let mut rng = Rng(77);
            for seed in 1.. {
                let (disk, tree) = work(size, seed, 200);
                let sectors = size as u64 / 512;
                let mut v = Volume::mount(disk.clone(), sectors).unwrap();
                v.set_in_use(true, T).unwrap();
                let mut now = tree.clone();
                let mut ids = rebuild(&mut v);
                (0..40).for_each(|_| { let _ = step(&mut v, &mut now, &mut ids, &mut rng, 50_000); });
                disk.0.borrow_mut().left = Some(1 << 30);
                let before = disk.0.borrow().writes;
                let whole = { let copy = Mem::new(disk.0.borrow().data.clone()); let _ = copy; before };
                let _ = whole;
                // cut right after the commit block: everything flushed twice, nothing in place yet
                let log = Rc::new(RefCell::new(0));
                let _ = log;
                let saved = disk.0.borrow().data.clone();
                v.commit(T).unwrap();
                let after = disk.0.borrow().data.clone();
                // journal blocks from the finished run, everything else from before it
                let mut data = saved;
                let j = v.extents(8).unwrap();
                for e in &j {
                    let r = e.start as usize * v.block_size()..(e.start as usize + e.len as usize) * v.block_size();
                    data[r.clone()].copy_from_slice(&after[r]);
                }
                // the head of the journal must still say that there is work
                let at = j[0].start as usize * v.block_size();
                let n = u32::from_be_bytes(data[at + 0x18..at + 0x1C].try_into().unwrap()) - 1;
                data[at + 0x18..at + 0x1C].copy_from_slice(&n.to_be_bytes());
                data[at + 0x1C..at + 0x20].copy_from_slice(&v.journal_was_at().to_be_bytes());
                std::fs::write(&args[1], &data).unwrap();
                let mut v = Volume::mount(Mem::new(data), sectors).unwrap();
                check(&mut v);
                assert!(snapshot(&mut v).unwrap() == now, "our own recovery");
                println!("we recover it to {} names", now.len());
                break;
            }
        }
        // a disk that grows while it is used: grow FILE FROM_MB TO_MB STEP_MB [SEED]  (FILE "-" = only test)
        Some("grow") => {
            let n = |i: usize| args[i].parse::<usize>().unwrap();
            let (mut size, to, by) = (n(2) << 20, n(3) << 20, n(4) << 20);
            let seed = args.get(5).map_or(5, |s| s.parse().unwrap());
            let (disk, mut tree) = work(size, seed, 300);
            let mut rng = Rng(seed);
            while size < to {
                let old = size as u64 / 512;
                size = (size + by).min(to);
                disk.0.borrow_mut().data.resize(size, 0xAA);
                // the power fails somewhere in the middle: the old size or the new size, never something else
                for _ in 0..12 {
                    let copy = Mem::new(disk.0.borrow().data.clone());
                    let mut v = Volume::mount(copy.clone(), size as u64 / 512).unwrap();
                    v.set_in_use(true, T).unwrap();
                    let was = v.total_bytes();
                    let most = if rng.below(2) == 0 { 2000 } else { 60 };
                    copy.0.borrow_mut().left = Some(rng.below(most));
                    let _ = v.grow(size as u64 / 512, T);
                    let after = copy.after_cut(&mut rng);
                    let mut v = Volume::mount(Mem::new(after), size as u64 / 512).unwrap();
                    check(&mut v);
                    assert!(v.total_bytes() == was || v.total_bytes() > was);
                    assert!(snapshot(&mut v).unwrap() == tree, "files changed");
                }
                let mut v = Volume::mount(disk.clone(), size as u64 / 512).unwrap();
                let free = v.free_bytes();
                v.grow(size as u64 / 512, T).unwrap();
                check(&mut v);
                assert!(v.free_bytes() > free && old > 0);
                let mut ids = rebuild(&mut v);
                for i in 0..200 { let _ = step(&mut v, &mut tree, &mut ids, &mut rng, 400_000); if i % 20 == 19 { v.commit(T).unwrap(); } }
                v.commit(T).unwrap();
                drop(v);
                let mut v = Volume::mount(disk.clone(), size as u64 / 512).unwrap();
                check(&mut v);
                assert!(snapshot(&mut v).unwrap() == tree);
                println!("  grown to {} MB: {} names, {} MB free", size >> 20, tree.len(), v.free_bytes() >> 20);
            }
            if args[1] != "-" { std::fs::write(&args[1], &disk.0.borrow().data).unwrap(); }
        }
        // is every bitmap, count and owner in this disk right?
        Some("check") => {
            let data = std::fs::read(&args[1]).unwrap();
            let n = data.len() as u64 / 512;
            let mut v = Volume::mount(Mem::new(data), n).unwrap();
            check(&mut v);
            println!("the disk is good: {} files and folders, {} MB free", snapshot(&mut v).unwrap().len(), v.free_bytes() >> 20);
        }
        Some("journal-bounds") => {
            let size = 8 << 20;
            let (disk, _) = work(size, 1, 20);
            let sectors = size as u64 / 512;
            let mut v = Volume::mount(disk.clone(), sectors).unwrap();
            let j = v.extents(8).unwrap();
            let at = j[0].start as usize * v.block_size();
            drop(v);
            let mut data = disk.0.borrow().data.clone();
            let length = u32::from_be_bytes(data[at + 0x10..at + 0x14].try_into().unwrap());
            // Out-of-bounds journal start (>= length) must return Err(Damaged), never panic
            data[at + 0x1C..at + 0x20].copy_from_slice(&length.to_be_bytes());
            assert!(matches!(Volume::mount(Mem::new(data), sectors), Err(Error::Damaged("journal"))));
            println!("journal-bounds ok (rejected OOB start={})", length);
        }
        Some("show") => {
            let data = std::fs::read(&args[1]).unwrap();
            let n = data.len() as u64 / 512;
            let mut v = Volume::mount(Mem::new(data), n).unwrap();
            println!("block {} bytes, read only: {}, {} MB free", v.block_size(), v.is_read_only(), v.free_bytes() >> 20);
            for (path, node) in snapshot(&mut v).unwrap() {
                match node {
                    Node::File(d, _) => println!("{path}  {} bytes, sum {}", d.len(), d.iter().fold(0u32, |a, &b| a.wrapping_mul(31).wrapping_add(b as u32))),
                    Node::Dir => println!("{path}/"),
                    Node::Link(t) => println!("{path} -> {t}"),
                    Node::Special(kind) => println!("{path} (kind {kind:#x})"),
                }
            }
        }
        _ => {
            println!("random work:");
            for (mb, seed) in [(8, 1), (20, 2), (64, 3), (200, 4), (300, 5)] {
                work(mb << 20, seed, 1200);
            }
            println!("power cuts:");
            let n = args.first().and_then(|a| a.parse().ok()).unwrap_or(400);
            power_cuts(8 << 20, n, 11);
            power_cuts(64 << 20, n / 4, 12);
        }
    }
}
