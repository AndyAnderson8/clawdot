//! A model file is untrusted input (spec 0007 REQ-WAK-002): damaged and forged files must give an error or a
//! working interpreter, never a panic, a hang or a large allocation.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use clawdot_wake::model::MAX_FILE_BYTES;
use clawdot_wake::{Engine, Error, Interpreter, Model, WordConfig};
use support::{Rng, model};

const MODELS: [&str; 2] = ["okay_nabu", "hey_mycroft"];

/// Load, and if that works run two inferences and a reset.
fn exercise(bytes: Vec<u8>) -> bool {
    match Interpreter::new(bytes) {
        Ok(mut i) => {
            let input = vec![-37i8; i.input_len()];
            let _ = i.invoke(&input);
            let _ = i.invoke(&input);
            i.reset();
            let _ = i.output_value();
            true
        }
        Err(_) => false,
    }
}

#[test]
fn req_wak_002_the_unmodified_models_load() {
    for name in MODELS {
        assert!(exercise(model(name)), "{name} must load");
    }
}

#[test]
fn req_wak_002_every_truncation_is_refused_or_runs() {
    for name in MODELS {
        let full = model(name);
        for cut in (0..full.len()).step_by(5) {
            let _ = exercise(full[..cut].to_vec());
        }
        for cut in full.len().saturating_sub(64)..full.len() {
            let _ = exercise(full[..cut].to_vec());
        }
    }
}

#[test]
fn req_wak_002_random_byte_damage_never_panics() {
    let mut rng = Rng(0x00c0_ffee_1234_5678);
    for name in MODELS {
        let full = model(name);
        let (mut loaded, mut refused) = (0, 0);
        for round in 0..4000 {
            let mut b = full.clone();
            let hits = 1 + rng.below(4);
            for _ in 0..hits {
                // Half the time damage the structure (the first 4 KiB holds the tables); half anywhere.
                let at = if round % 2 == 0 {
                    rng.below(b.len().min(4096))
                } else {
                    rng.below(b.len())
                };
                b[at] = match rng.below(6) {
                    0 => 0,
                    1 => 0xff,
                    2 => 0x7f,
                    3 => 0x80,
                    4 => b[at].wrapping_add(1),
                    _ => (rng.next() & 0xff) as u8,
                };
            }
            if exercise(b) {
                loaded += 1;
            } else {
                refused += 1;
            }
        }
        println!("{name}: {loaded} damaged files still loaded, {refused} refused");
        assert!(refused > 0, "damage should be noticed at least sometimes");
    }
}

#[test]
fn req_wak_002_damage_to_whole_words_never_panics() {
    // Overwrite aligned 32-bit words with extreme values: offsets, lengths, dimensions and indices.
    let mut rng = Rng(0x0bad_cafe_dead_beef);
    let full = model("okay_nabu");
    for _ in 0..4000 {
        let mut b = full.clone();
        let at = rng.below(b.len().min(8192) / 4) * 4;
        let v: u32 = match rng.below(7) {
            0 => 0,
            1 => u32::MAX,
            2 => 0x8000_0000,
            3 => 0x7fff_ffff,
            4 => 1 << 20,
            5 => rng.below(300) as u32,
            _ => (rng.next() >> 32) as u32,
        };
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        let _ = exercise(b);
    }
}

#[test]
fn req_wak_002_garbage_and_oversize_input_is_refused() {
    assert!(Interpreter::new(Vec::new()).is_err());
    assert!(Interpreter::new(vec![0; 3]).is_err());
    assert!(Interpreter::new(vec![0xff; 1000]).is_err());
    let mut rng = Rng(7);
    for len in [8usize, 64, 1000, 5000] {
        let b: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        assert!(Interpreter::new(b).is_err());
    }
    let mut big = model("okay_nabu");
    big.resize(1 << 20 | 1, 0);
    assert!(matches!(
        Model::parse(big),
        Err(clawdot_wake::Error::Limit(_))
    ));
    assert!(Engine::new(vec![WordConfig::new(vec![1, 2, 3], 0.9, 5)]).is_err());
}

#[test]
fn req_wak_001_an_operator_outside_the_supported_set_is_named() {
    // Damage the tables near the start of the file until the operator-code table points at an operator outside the
    // supported set; the refusal must carry the reason.
    let mut b = model("hey_mycroft");
    let tflite = b.clone();
    let mut rng = Rng(99);
    let mut named = false;
    for _ in 0..4000 {
        b.copy_from_slice(&tflite);
        let at = rng.below(b.len().min(2048));
        b[at] = b[at].wrapping_add(1 + rng.below(40) as u8);
        if let Err(clawdot_wake::Error::Unsupported(m)) = Interpreter::new(b.clone()) {
            assert!(!m.is_empty());
            named = true;
            break;
        }
    }
    assert!(
        named,
        "no damaged file produced an 'unsupported' refusal in 4000 tries"
    );
}

/// A FlatBuffers writer for files a converter never writes. It only points forward, as the model reader requires:
/// an offset slot is written as zero and linked once its target has been written after it.
#[derive(Debug, Default)]
struct Fb(Vec<u8>);

/// A placeholder for an offset.
const SLOT: &[u8] = &[0; 4];

impl Fb {
    fn put(&mut self, bytes: &[u8]) -> usize {
        let at = self.0.len();
        self.0.extend_from_slice(bytes);
        at
    }

    /// Point the offset slot at `slot` to `target`.
    fn link(&mut self, slot: usize, target: usize) {
        let off = u32::try_from(target - slot).unwrap();
        self.0[slot..slot + 4].copy_from_slice(&off.to_le_bytes());
    }

    /// A table, its vtable first, with `(field index, bytes)` per present field. Returns the table and where each
    /// field's bytes went.
    fn table(&mut self, fields: &[(usize, &[u8])]) -> (usize, Vec<usize>) {
        let slots = fields.iter().map(|f| f.0 + 1).max().unwrap_or(0);
        let mut offsets = vec![0u16; slots];
        let mut at = 4u16;
        for &(index, bytes) in fields {
            offsets[index] = at;
            at += u16::try_from(bytes.len()).unwrap();
        }
        let vtable = self.put(&u16::try_from(4 + 2 * slots).unwrap().to_le_bytes());
        self.put(&at.to_le_bytes());
        for o in offsets {
            self.put(&o.to_le_bytes());
        }
        let back = i32::try_from(self.0.len() - vtable).unwrap();
        let table = self.put(&back.to_le_bytes());
        let places = fields.iter().map(|&(_, bytes)| self.put(bytes)).collect();
        (table, places)
    }

    /// A vector of `count` elements, given as their bytes.
    fn vector(&mut self, count: usize, elements: &[u8]) -> usize {
        let at = self.put(&u32::try_from(count).unwrap().to_le_bytes());
        self.put(elements);
        at
    }

    /// A vector of `count` table offsets to be linked later: the vector and its slots.
    fn offsets(&mut self, count: usize) -> (usize, Vec<usize>) {
        let at = self.vector(count, &vec![0; 4 * count]);
        (at, (0..count).map(|i| at + 4 + 4 * i).collect())
    }
}

fn i32s(v: &[i32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// A model with one operator code, the constant `buffers` (index 0 is the usual empty one) and `copies` subgraph
/// entries that all point at the one subgraph `body` writes.
fn model_with(
    code: i32,
    copies: usize,
    buffers: &[&[u8]],
    body: impl FnOnce(&mut Fb) -> usize,
) -> Vec<u8> {
    let mut f = Fb::default();
    let root = f.put(SLOT);
    f.put(b"TFL3");
    let (table, at) = f.table(&[(0, &3i32.to_le_bytes()), (1, SLOT), (2, SLOT), (4, SLOT)]);
    f.link(root, table);
    let (codes, slots) = f.offsets(1);
    f.link(at[1], codes);
    let (op_code, _) = f.table(&[(3, &code.to_le_bytes())]);
    f.link(slots[0], op_code);
    let (bv, slots) = f.offsets(buffers.len());
    f.link(at[3], bv);
    for (slot, data) in slots.into_iter().zip(buffers) {
        let (b, bat) = f.table(&[(0, SLOT)]);
        f.link(slot, b);
        let d = f.vector(data.len(), data);
        f.link(bat[0], d);
    }
    let (subgraphs, slots) = f.offsets(copies);
    f.link(at[2], subgraphs);
    let sg = body(&mut f);
    for s in slots {
        f.link(s, sg);
    }
    f.0
}

/// A subgraph of `n` operator entries that all point at the one operator `op` writes.
fn shared_operators(f: &mut Fb, n: usize, op: impl FnOnce(&mut Fb) -> usize) -> usize {
    let (sg, at) = f.table(&[(3, SLOT)]);
    let (ops, slots) = f.offsets(n);
    f.link(at[0], ops);
    let op = op(f);
    for s in slots {
        f.link(s, op);
    }
    sg
}

/// A subgraph of `n` tensor entries that all point at one scalar with a quantisation table of 1,024 channels.
fn shared_tensors(f: &mut Fb, n: usize) -> usize {
    let (sg, at) = f.table(&[(0, SLOT)]);
    let (tv, slots) = f.offsets(n);
    f.link(at[0], tv);
    let (t, tat) = f.table(&[(4, SLOT)]);
    for s in slots {
        f.link(s, t);
    }
    let (q, qat) = f.table(&[(2, SLOT), (3, SLOT)]);
    f.link(tat[0], q);
    let scale = f.vector(1024, &1f32.to_le_bytes().repeat(1024));
    f.link(qat[0], scale);
    let zero_points = f.vector(1024, &[0; 8 * 1024]);
    f.link(qat[1], zero_points);
    sg
}

/// One subgraph with `tensors` as (shape, type code, buffer), the graph input and output, and one operator with
/// these inputs and outputs and an options table of defaults.
fn one_operator(
    f: &mut Fb,
    tensors: &[(&[i32], i8, u32)],
    io: (i32, i32),
    op_inputs: &[i32],
    op_outputs: &[i32],
) -> usize {
    let (sg, at) = f.table(&[(0, SLOT), (1, SLOT), (2, SLOT), (3, SLOT)]);
    let (tv, slots) = f.offsets(tensors.len());
    f.link(at[0], tv);
    for (slot, &(shape, ty, buffer)) in slots.into_iter().zip(tensors) {
        let (t, tat) = f.table(&[
            (0, SLOT),
            (1, &ty.to_le_bytes()),
            (2, &buffer.to_le_bytes()),
        ]);
        f.link(slot, t);
        let s = f.vector(shape.len(), &i32s(shape));
        f.link(tat[0], s);
    }
    for (place, tensor) in [(at[1], io.0), (at[2], io.1)] {
        let v = f.vector(1, &tensor.to_le_bytes());
        f.link(place, v);
    }
    let (ops, slots) = f.offsets(1);
    f.link(at[3], ops);
    let (op, oat) = f.table(&[(0, &0u32.to_le_bytes()), (1, SLOT), (2, SLOT), (4, SLOT)]);
    f.link(slots[0], op);
    for (place, list) in [(oat[1], op_inputs), (oat[2], op_outputs)] {
        let v = f.vector(list.len(), &i32s(list));
        f.link(place, v);
    }
    let (options, _) = f.table(&[]);
    f.link(oat[3], options);
    sg
}

#[test]
fn req_wak_002_shared_offsets_cannot_multiply_a_variable_name() {
    // Four subgraph entries point at one subgraph, its 1,024 operator entries at one VAR_HANDLE, and that one's
    // name fills the rest of a 1 MiB file: copied per operator, that was 4 GiB.
    let file = model_with(142, 4, &[], |f| {
        shared_operators(f, 1024, |f| {
            let (op, at) = f.table(&[(0, &0u32.to_le_bytes()), (4, SLOT)]);
            let (options, oat) = f.table(&[(1, SLOT)]);
            f.link(at[1], options);
            let len = MAX_FILE_BYTES - f.0.len() - 4;
            let name = f.vector(len, &vec![b'v'; len]);
            f.link(oat[0], name);
            op
        })
    });
    assert_eq!(file.len(), MAX_FILE_BYTES);
    assert!(matches!(Model::parse(file), Err(Error::Limit(_))));

    // The name itself is capped at 256 bytes.
    let named = |len: usize| {
        model_with(142, 1, &[], |f| {
            shared_operators(f, 1, |f| {
                let (op, at) = f.table(&[(0, &0u32.to_le_bytes()), (4, SLOT)]);
                let (options, oat) = f.table(&[(1, SLOT)]);
                f.link(at[1], options);
                let name = f.vector(len, &vec![b'v'; len]);
                f.link(oat[0], name);
                op
            })
        })
    };
    assert!(Model::parse(named(256)).is_ok());
    assert!(matches!(Model::parse(named(257)), Err(Error::Limit(_))));
}

#[test]
fn req_wak_002_shared_offsets_cannot_multiply_operator_lists_or_quantisation() {
    // 4 x 1,024 operators sharing one list of 1,024 inputs: 16 MiB of copies from a 25 KiB file.
    let inputs = |copies: usize, n: usize| {
        model_with(22, copies, &[], |f| {
            shared_operators(f, n, |f| {
                let (op, at) = f.table(&[(0, &0u32.to_le_bytes()), (1, SLOT)]);
                let list = f.vector(1024, &i32s(&[-1; 1024]));
                f.link(at[1], list);
                op
            })
        })
    };
    assert!(Model::parse(inputs(1, 8)).is_ok(), "a few copies are fine");
    assert!(matches!(
        Model::parse(inputs(4, 1024)),
        Err(Error::Limit(_))
    ));

    // 4 x 1,024 tensors sharing one quantisation table of 1,024 channels: 48 MiB from a 37 KiB file.
    let quantised = |copies: usize, n: usize| model_with(22, copies, &[], |f| shared_tensors(f, n));
    assert!(
        Model::parse(quantised(1, 8)).is_ok(),
        "a few copies are fine"
    );
    assert!(matches!(
        Model::parse(quantised(4, 1024)),
        Err(Error::Limit(_))
    ));
}

#[test]
fn req_wak_002_a_zero_dimension_does_not_hide_huge_ones() {
    // [0, 2^31 - 1, 2^31 - 1, 2^31 - 1] has no elements, so the element limit passed it, and the CONCATENATION
    // planner's product of the trailing dimensions overflowed.
    let concat = |shape: &[i32]| {
        model_with(2, 1, &[], |f| {
            one_operator(f, &[(shape, 9, 0), (shape, 9, 0)], (0, 1), &[0], &[1])
        })
    };
    let m = i32::MAX;
    assert!(matches!(
        Model::parse(concat(&[0, m, m, m])),
        Err(Error::Limit(_))
    ));
    assert!(matches!(
        Interpreter::new(concat(&[0, m, m, m])),
        Err(Error::Limit(_))
    ));
    // Every dimension within the element limit is not enough: 2^60 still overflows 32 bits.
    let big = 1 << 20;
    assert!(matches!(
        Model::parse(concat(&[0, big, big, big])),
        Err(Error::Limit(_))
    ));
    assert!(
        Model::parse(concat(&[0, 2, 2, 2])).is_ok(),
        "an empty tensor of small dimensions is still read"
    );
}

#[test]
fn req_wak_002_a_fully_connected_size_that_wraps_in_32_bits_is_refused() {
    // 65,280 batches times 65,794 output channels is 2^32 + 65,024. In 32-bit arithmetic that wrapped to the
    // output size, passing the size check and the compute limit, and planned 4.3 billion multiply-accumulates.
    let (batches, out_c, wrapped): (i32, i32, i32) = (65_280, 65_794, 65_024);
    assert_eq!(
        i64::from(batches) * i64::from(out_c),
        (1 << 32) + i64::from(wrapped)
    );
    let weights = vec![1u8; 65_794];
    let file = model_with(9, 1, &[&[], &weights], |f| {
        one_operator(
            f,
            &[
                (&[batches, 1], 9, 0),
                (&[out_c, 1], 9, 1),
                (&[wrapped], 9, 0),
            ],
            (0, 2),
            &[0, 1],
            &[2],
        )
    });
    match Interpreter::new(file) {
        Err(Error::Invalid(m)) => assert!(m.contains("FULLY_CONNECTED output size"), "{m}"),
        other => panic!("expected the output size to be refused, got {other:?}"),
    }
}
