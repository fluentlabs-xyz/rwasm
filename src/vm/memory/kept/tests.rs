use super::{
    super::{view::View, GlobalMemory, Pages},
    *,
};
use crate::{
    v2::{testgen::first_bytes, Instance, InstanceConfig, Module, Outcome, Source},
    ImportLinker, TrapCode, N_DEFAULT_MAX_CODE_LEN,
};
use alloc::vec;
use rand::{rngs::StdRng, Rng, SeedableRng};
use std::sync::Arc;

const PAGE: usize = 65536;
/// The most pages of a memory here: a little more than a buffer of `LARGE` has.
const LIMIT: u32 = (LARGE / PAGE) as u32 + 40;

/// The most pages of a memory here whose marks are there.
fn limit(marked: Marked) -> usize {
    match marked {
        Marked::Beside => LIMIT as usize,
        Marked::Below => BELOW * MARKED / PAGE,
    }
}

/// An idle buffer: its form, its size, and which of the modules' memories it holds as its first
/// contents.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Idle {
    marked: Marked,
    size: usize,
    first: Option<usize>,
}

/// The table of events in plain words: the idle buffers, the one unused for longest first, and what
/// all kept ones hold together.
#[derive(Default)]
struct Account {
    idle: Vec<Idle>,
    count: usize,
    /// How often a memory met its first contents, and how often those of another had to go.
    met: usize,
    gone: usize,
}

impl Account {
    fn idle_bytes(&self) -> usize {
        self.idle.iter().map(|it| it.size).sum()
    }
}

/// A memory, what it must hold, and its buffer with whether that counts.
struct Twin {
    marked: Marked,
    memory: GlobalMemory,
    bytes: Vec<u8>,
    buffer: usize,
    first: Option<usize>,
    counts: bool,
}

fn data_bytes(first: &Memory) -> usize {
    first.data.iter().map(|segment| segment.bytes.len()).sum()
}

/// The memories of some modules: one without pages, one without data, one with empty segments alone,
/// one with much data, and random ones, whose segments often overlap and end where a piece does.
fn first_contents(random: &mut StdRng) -> Vec<Arc<Memory>> {
    let segment = |offset: usize, bytes| DataSegment {
        offset: offset as u32,
        bytes,
    };
    let mut all = vec![
        (0, vec![]),
        (2, vec![]),
        (1, vec![segment(PAGE, vec![]), segment(7, vec![])]),
        (17, vec![segment(5 * PAGE + 1, vec![9; 700_001])]),
    ];
    for _ in 0..4 {
        let pages = random.random_range(1..18);
        let near = random.random_range(0..pages * PAGE / MARKED) * MARKED;
        let data = (0..random.random_range(1..6)).map(|_| {
            let offset = near + random.random_range(0..MARKED);
            let end = match random.random_range(0..3) {
                0 => near + MARKED,
                1 => offset + random.random_range(0..9),
                _ => offset + random.random_range(0..3 * MARKED),
            };
            let len = end.min(pages * PAGE).saturating_sub(offset);
            segment(offset, vec![random.random_range(1..=255); len])
        });
        all.push((pages, data.collect()));
    }
    let memory = |(pages, data): (usize, _)| Memory {
        initial_pages: pages as u32,
        page_limit: LIMIT,
        data,
    };
    all.into_iter().map(|it| memory(it).into()).collect()
}

impl Twin {
    /// The memory of an instance of the module whose memory is `modules[of]`.
    fn begun(
        marked: Marked,
        is_lasting: bool,
        of: usize,
        modules: &[Arc<Memory>],
        account: &mut Account,
    ) -> Self {
        let mut twin = Self::new(marked, is_lasting);
        let first = &modules[of];
        let is_it = |it: &Idle| it.first == Some(of) && it.marked == marked;
        let waiting = account.idle.iter().rposition(is_it);
        if let Some(at) = waiting.filter(|_| !is_lasting) {
            twin.buffer = account.idle.remove(at).size;
            twin.counts = true;
            account.met += 1;
        } else {
            twin.gets_room(first.initial_pages as usize * PAGE, modules, account);
        }
        twin.first = Some(of).filter(|_| data_bytes(first) != 0);
        twin.memory.begin(first).unwrap();
        twin.bytes = first_bytes(first, first.initial_pages as usize * PAGE);
        twin
    }

    fn new(marked: Marked, is_lasting: bool) -> Self {
        let limit = Pages::new_unchecked(limit(marked) as u32);
        let mut memory = match marked {
            Marked::Beside => GlobalMemory::new(Pages::new_unchecked(0), limit),
            Marked::Below => GlobalMemory::marked_below(limit),
        };
        if is_lasting {
            memory.set_lasting();
        }
        Self {
            marked,
            memory,
            bytes: vec![],
            buffer: 0,
            first: None,
            counts: false,
        }
    }

    fn grow(&mut self, pages: usize, modules: &[Arc<Memory>], account: &mut Account) {
        let len = self.bytes.len() + pages * PAGE;
        let grown = self.memory.grow(Pages::new_unchecked(pages as u32));
        if len > limit(self.marked) * PAGE {
            assert!(grown.is_none());
            return;
        }
        assert_eq!(grown.map(u32::from), Some((self.bytes.len() / PAGE) as u32));
        self.bytes.resize(len, 0);
        self.gets_room(len, modules, account);
    }

    /// What `account` says of a memory that comes to have `len` bytes.
    fn gets_room(&mut self, len: usize, modules: &[Arc<Memory>], account: &mut Account) {
        if self.buffer == 0 && len != 0 && !self.memory.is_lasting {
            let price = |it: &Idle| it.size + it.first.map_or(0, |of| data_bytes(&modules[of]));
            let fits = |it: &&Idle| it.size >= len && it.marked == self.marked;
            if let Some(least) = account.idle.iter().filter(fits).map(price).min() {
                let is_it = |it: &Idle| fits(&it) && price(it) == least;
                let at = account.idle.iter().position(is_it);
                let lent = account.idle.remove(at.unwrap());
                account.gone += usize::from(lent.first.is_some());
                (self.buffer, self.counts) = (lent.size, true);
            }
        }
        if len > self.buffer {
            if self.counts {
                account.count -= self.buffer;
            }
            let asked = if len > 32 << 20 {
                len.max(64 << 20)
            } else {
                len
            };
            if asked > 4 << 20 {
                account.count -= account.idle_bytes();
                account.idle.clear();
            }
            (self.buffer, self.counts) = (asked, false);
        }
    }

    /// Writes by one of the ways that there are.
    fn write(&mut self, random: &mut StdRng) {
        let size = self.bytes.len();
        // often across an edge of what one mark stands for, or up to the end
        let edge = random.random_range(0..=size / MARKED) * MARKED;
        let at = match random.random_range(0..4) {
            0 => random.random_range(0..=size),
            _ => (edge + random.random_range(0..4)).saturating_sub(random.random_range(0..6)),
        }
        .min(size);
        let len = match random.random_range(0..4) {
            0 => random.random_range(0..3 * MARKED),
            _ => random.random_range(0..9),
        }
        .min(size - at);
        let mut new = vec![random.random_range(1..=255u8); len];
        match random.random_range(0..6) {
            0 => self.memory.write(at, &new).unwrap(),
            1 => {
                let window = self.memory.tracked_mut(at, len).unwrap();
                window.copy_from_slice(&new);
            }
            2 => {
                let offset = random.random_range(0..=at);
                let address = (at - offset) as u32;
                let window = self.memory.store_window(address, offset as u32, len);
                window.unwrap().copy_from_slice(&new);
            }
            3 | 4 => {
                // as the interpreter's loop stores a pair of words, a word, a half and a byte
                let way = random.random_range(0..4);
                let value: u64 = random.random();
                if self.marked == Marked::Below {
                    let bytes = &value.to_le_bytes()[..8 >> way];
                    if at + bytes.len() <= size {
                        self.write_apart(at, bytes);
                    }
                    return;
                }
                let mut view = self.memory.view();
                let stored = if way == 0 {
                    view.store64((at as u32).into(), 0, value)
                } else {
                    let store = [View::store, View::store16, View::store8][way - 1];
                    store(&mut view, (at as u32).into(), 0, (value as u32).into())
                };
                if stored.is_err() {
                    return;
                }
                new = value.to_le_bytes()[..8 >> way].to_vec();
            }
            _ => {
                let from = random.random_range(0..=size - len);
                self.memory.copy_within(from, at, len).unwrap();
                self.bytes.copy_within(from..from + len, at);
                return;
            }
        }
        self.bytes[at..at + new.len()].copy_from_slice(&new);
    }

    /// Writes as another machine does: past the memory's own functions, with the marks of the first
    /// and of the last byte, and the words behind as they are.
    fn write_apart(&mut self, at: usize, bytes: &[u8]) {
        let origin = self.memory.origin();
        for at in [at, at + bytes.len() - 1] {
            // SAFETY: the marks are there, a word for each piece, and nothing else has the memory.
            unsafe {
                let marks = origin.sub(MARKS_BELOW).cast::<u32>();
                marks.add(at / MARKED).write(1);
            }
        }
        // SAFETY: the memory has the bytes at `at`, its buffer as many behind its end, which lies on
        // a word.
        unsafe {
            origin.add(at).copy_from(bytes.as_ptr(), bytes.len());
            let behind = origin.add(self.bytes.len()).cast::<u64>();
            behind.write_unaligned(behind.read_unaligned());
        }
        self.bytes[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// The memory holds what it must, and its buffer nothing behind it.
    fn check(&self) {
        let buffer = &self.memory.buffer;
        assert_eq!(buffer.size(), self.buffer, "size of the buffer");
        assert_eq!(buffer.share.is_some(), self.counts);
        let mut words = &buffer.words[..];
        match self.marked {
            Marked::Beside => assert!(buffer.marks.len() * WORD * MARKED >= self.buffer),
            Marked::Below if self.buffer == 0 => assert!(words.is_empty()),
            Marked::Below => {
                assert!(is_zero(&words[self.buffer.div_ceil(MARKED)..BELOW]));
                words = &words[BELOW..];
                assert_eq!(words.len(), self.buffer / WORD + BEHIND);
            }
        }
        assert!(self.memory.data() == self.bytes, "bytes of the memory");
        assert!(is_zero(&words[self.bytes.len() / WORD..]), "bytes behind");
        assert!(self.bytes.len() <= 32 << 20 || self.buffer >= 64 << 20);
    }

    fn end(self, account: &mut Account) {
        let in_use = account.count - account.idle_bytes();
        let room = 4 << 20;
        if self.buffer == 0 || !self.counts && in_use + self.buffer > room {
            return;
        }
        if !self.counts {
            while account.count + self.buffer > room {
                account.count -= account.idle.remove(0).size;
            }
            account.count += self.buffer;
        }
        account.idle.push(Idle {
            marked: self.marked,
            size: self.buffer,
            first: self.first,
        });
    }
}

fn is_zero<N: Copy + Into<u32>>(numbers: &[N]) -> bool {
    let any = |chunk: &[N]| chunk.iter().fold(0, |any, number| any | (*number).into());
    numbers.chunks(1024).all(|chunk| any(chunk) == 0)
}

/// Whether every piece without a mark holds what the first contents of the buffer say.
fn is_as_marked(buffer: &mut Buffer) -> bool {
    let first = buffer.first.as_ref().map(|first| first.memory.clone());
    let image = first_bytes(&first.unwrap_or_default(), buffer.size());
    let (marks, memory) = match buffer.marked {
        Marked::Beside => (bytes_of(&mut buffer.marks).to_vec(), &mut buffer.words[..]),
        Marked::Below => {
            let (marks, memory) = buffer.words.split_at_mut(BELOW);
            assert!(marks.iter().all(|mark| *mark <= 1));
            (marks.iter().map(|mark| *mark as u8).collect(), memory)
        }
    };
    let mut pieces = bytes_of(memory)
        .chunks(MARKED)
        .zip(image.chunks(MARKED))
        .zip(marks);
    pieces.all(|((piece, image), mark)| mark != 0 || piece == image)
}

fn pages(random: &mut StdRng) -> usize {
    let bound = MOST_KEPT / PAGE;
    match random.random_range(0..200) {
        0..120 => random.random_range(1..20),
        120..150 => random.random_range(0..3),
        150..190 => random.random_range(bound - 20..bound + 3),
        190..198 => random.random_range(1..4 * bound),
        // around the half of a large buffer, and around a large one
        _ => LARGE / PAGE / random.random_range(1..=2) - 2 + random.random_range(0..5),
    }
}

/// Random memories against [`Twin`] and [`Account`]: those of modules, several open at once, and
/// those that start with nothing. `SEED=<n>` runs one of them alone.
#[test]
fn a_kept_buffer_is_as_good_as_a_new_one() {
    let seed = std::env::var("SEED").map(|seed| seed.parse().unwrap());
    let seeds = seed.map_or(0..50, |seed: u64| seed..seed + 1);
    let is_whole_run = seeds.end - seeds.start > 1;
    let (mut met, mut gone) = (0, 0);
    for seed in seeds {
        println!("repeat with SEED={seed}");
        let mut random = StdRng::seed_from_u64(seed);
        let modules = first_contents(&mut random);
        KEPT.set(Kept::default());
        let mut account = Account::default();
        let mut memories: Vec<Twin> = vec![];
        for _ in 0..400 {
            let at = random.random_range(0..=memories.len().min(6));
            if at >= memories.len() {
                let is_lasting = random.random_range(0..8) == 0;
                let marked = [Marked::Beside, Marked::Below][random.random_range(0..2)];
                memories.push(match random.random_range(0..4) {
                    0 => Twin::new(marked, is_lasting),
                    _ => {
                        let of = random.random_range(0..modules.len());
                        Twin::begun(marked, is_lasting, of, &modules, &mut account)
                    }
                });
                memories[at].check();
            }
            let twin = &mut memories[at];
            match random.random_range(0..10) {
                0..2 => twin.grow(pages(&mut random), &modules, &mut account),
                2..7 => (0..4).for_each(|_| twin.write(&mut random)),
                _ => {
                    twin.check();
                    memories.swap_remove(at).end(&mut account);
                }
            }
            if let Some(twin) = memories.get(at) {
                twin.check();
            }
            KEPT.with_borrow_mut(|kept| {
                let idle = kept.idle.iter().map(|it| Idle {
                    marked: it.marked,
                    size: it.size(),
                    first: it.first.as_ref().map(|first| {
                        let is_it = |memory| Arc::ptr_eq(memory, &first.memory);
                        modules.iter().position(is_it).unwrap()
                    }),
                });
                assert_eq!(idle.collect::<Vec<_>>(), account.idle, "idle buffers");
                for buffer in &mut kept.idle {
                    assert!(is_as_marked(buffer), "pieces of an idle buffer");
                }
                let count = kept.count.load(Ordering::Relaxed);
                assert_eq!(count, account.count, "count of the kept bytes");
                assert!(count <= 4 << 20);
                let lent = memories.iter().filter(|twin| twin.counts);
                let lent: usize = lent.map(|twin| twin.buffer).sum();
                assert_eq!(count, lent + account.idle_bytes());
            });
        }
        met += account.met;
        gone += account.gone;
    }
    if is_whole_run {
        assert!(met > 200 && gone > 200, "{met} met, {gone} gone");
    }
}

/// A lent buffer that ends on another thread leaves the count of its own, and joins that of the other.
#[test]
fn a_buffer_that_ends_on_another_thread_changes_owner() {
    fn grown() -> GlobalMemory {
        let mut memory = GlobalMemory::new(Pages::new_unchecked(0), Pages::new_unchecked(LIMIT));
        memory.grow(Pages::new_unchecked(2)).unwrap();
        memory
    }
    let kept = || {
        KEPT.with_borrow(|kept| {
            let count = kept.count.load(Ordering::Relaxed);
            (kept.idle.len(), count)
        })
    };
    drop(grown());
    assert_eq!(kept(), (1, 2 * PAGE));
    let mut memory = grown();
    memory.write(7, &[1; 9]).unwrap();
    assert_eq!(kept(), (0, 2 * PAGE));
    std::thread::spawn(move || {
        drop(memory);
        assert_eq!(kept(), (1, 2 * PAGE));
        assert!(is_zero(grown().data()));
    })
    .join()
    .unwrap();
    assert_eq!(kept(), (0, 0));
}

/// The instances that stay leave the kept buffer to the one that comes and goes.
#[test]
fn a_lasting_instance_takes_no_kept_buffer() {
    let wasm = r#"(module (memory (export "memory") 2) (func (export "main")
        (i32.store (i32.const 70000) (i32.const 5))))"#;
    let wasm = wat::parse_str(wasm).unwrap();
    let (linker, code) = (ImportLinker::default(), N_DEFAULT_MAX_CODE_LEN);
    let compiled = Module::compile(&wasm, "main", LIMIT, code, &linker, None, Source::LeftOut);
    let module = Arc::new(compiled.unwrap().module);
    let instance = |is_lasting| {
        let config = InstanceConfig {
            is_lasting,
            ..InstanceConfig::default()
        };
        let mut instance = Instance::with_config(
            module.clone(),
            (),
            |_, _, _, _| Err(TrapCode::UnknownExternalFunction),
            config,
        )
        .unwrap();
        assert!(is_zero(instance.memory()));
        let ended = instance.execute(0, &[], &mut []);
        assert!(matches!(ended, Ok(Outcome::Ended)), "{ended:?}");
        instance
    };
    let idle = || KEPT.with_borrow(|kept| kept.idle.len());
    drop(instance(false));
    assert_eq!(idle(), 1);
    let lasting = [instance(true), instance(true)];
    assert_eq!(idle(), 1);
    let passing = instance(false);
    assert_eq!(idle(), 0);
    drop((lasting, passing));
}
