use super::{
    super::{view::View, GlobalMemory, Pages},
    *,
};
use crate::{
    v2::{Instance, InstanceConfig, Module, Outcome, Source},
    ImportLinker, TrapCode, N_DEFAULT_MAX_CODE_LEN,
};
use alloc::vec;
use rand::{rngs::StdRng, Rng, SeedableRng};
use std::sync::Arc;

const PAGE: usize = 65536;
/// The most pages of a memory here: a little more than a buffer of `LARGE` has.
const LIMIT: u32 = (LARGE / PAGE) as u32 + 40;

/// The table of events in plain words: the sizes of the idle buffers, the one unused for longest
/// first, and what all kept ones hold together.
#[derive(Default)]
struct Account {
    idle: Vec<usize>,
    count: usize,
}

/// A memory, what it must hold, and the size of its buffer with whether that counts.
struct Twin {
    memory: GlobalMemory,
    bytes: Vec<u8>,
    buffer: usize,
    counts: bool,
}

impl Twin {
    fn new(is_lasting: bool) -> Self {
        let mut memory = GlobalMemory::new(Pages::new_unchecked(0), Pages::new_unchecked(LIMIT));
        if is_lasting {
            memory.set_lasting();
        }
        Self {
            memory,
            bytes: vec![],
            buffer: 0,
            counts: false,
        }
    }

    fn grow(&mut self, pages: usize, account: &mut Account) {
        let len = self.bytes.len() + pages * PAGE;
        let grown = self.memory.grow(Pages::new_unchecked(pages as u32));
        if len > LIMIT as usize * PAGE {
            assert!(grown.is_none());
            return;
        }
        assert_eq!(grown.map(u32::from), Some((self.bytes.len() / PAGE) as u32));
        self.bytes.resize(len, 0);
        if self.buffer == 0 && len != 0 && !self.memory.is_lasting {
            let fitting = account.idle.iter().filter(|size| **size >= len);
            if let Some(&least) = fitting.min() {
                let at = account.idle.iter().position(|size| *size == least);
                account.idle.remove(at.unwrap());
                (self.buffer, self.counts) = (least, true);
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
                account.count -= account.idle.drain(..).sum::<usize>();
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

    /// The memory holds what it must, and its buffer nothing behind it.
    fn check(&self) {
        let buffer = &self.memory.buffer;
        assert_eq!(buffer.size(), self.buffer, "size of the buffer");
        assert_eq!(buffer.share.is_some(), self.counts);
        assert!(buffer.marks.len() * WORD * MARKED >= self.buffer);
        assert!(self.memory.data() == self.bytes, "bytes of the memory");
        assert!(
            is_zero(&buffer.words[self.bytes.len() / WORD..]),
            "bytes behind"
        );
        assert!(self.bytes.len() <= 32 << 20 || self.buffer >= 64 << 20);
    }

    fn end(self, account: &mut Account) {
        let idle: usize = account.idle.iter().sum();
        let room = 4 << 20;
        if self.buffer == 0 || !self.counts && account.count - idle + self.buffer > room {
            return;
        }
        if !self.counts {
            while account.count + self.buffer > room {
                account.count -= account.idle.remove(0);
            }
            account.count += self.buffer;
        }
        account.idle.push(self.buffer);
    }
}

fn is_zero<N: Copy + Into<u32>>(numbers: &[N]) -> bool {
    let any = |chunk: &[N]| chunk.iter().fold(0, |any, number| any | (*number).into());
    numbers.chunks(1024).all(|chunk| any(chunk) == 0)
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

/// Random memories against [`Twin`] and [`Account`]. `SEED=<n>` runs one of them alone.
#[test]
fn a_kept_buffer_is_as_good_as_a_new_one() {
    let seed = std::env::var("SEED").map(|seed| seed.parse().unwrap());
    let seeds = seed.map_or(0..40, |seed: u64| seed..seed + 1);
    for seed in seeds {
        println!("repeat with SEED={seed}");
        let mut random = StdRng::seed_from_u64(seed);
        KEPT.set(Kept::default());
        let mut account = Account::default();
        let mut memories: Vec<Twin> = vec![];
        for _ in 0..400 {
            let at = random.random_range(0..=memories.len().min(6));
            if at >= memories.len() {
                memories.push(Twin::new(random.random_range(0..8) == 0));
            }
            let twin = &mut memories[at];
            match random.random_range(0..10) {
                0..3 => twin.grow(pages(&mut random), &mut account),
                3..8 => (0..4).for_each(|_| twin.write(&mut random)),
                _ => {
                    twin.check();
                    memories.swap_remove(at).end(&mut account);
                }
            }
            if let Some(twin) = memories.get(at) {
                twin.check();
            }
            KEPT.with_borrow(|kept| {
                let sizes: Vec<_> = kept.idle.iter().map(|it| it.size()).collect();
                assert_eq!(sizes, account.idle, "sizes of the idle buffers");
                for buffer in &kept.idle {
                    assert!(is_zero(&buffer.words), "bytes of an idle buffer");
                    assert!(buffer.marks.iter().all(|marks| *marks == 0));
                }
                let count = kept.count.load(Ordering::Relaxed);
                assert_eq!(count, account.count, "count of the kept bytes");
                assert!(count <= 4 << 20);
                let lent = memories.iter().filter(|twin| twin.counts);
                let lent: usize = lent.map(|twin| twin.buffer).sum();
                assert_eq!(count, lent + sizes.iter().sum::<usize>());
            });
        }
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
