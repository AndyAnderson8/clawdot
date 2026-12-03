//! Reading untrusted JSON without building a `serde_json::Value` tree (REQ-NFR-116).
//!
//! A `Value` costs far more than the text it came from: every object is a map with its own heap node (several
//! hundred bytes on a 64-bit build), so 4 MB of `{"id":"m1"},` becomes more than 300 MB. A reply from another
//! server, or a request body, is therefore read into a typed struct that names only the fields it needs; serde
//! skips everything else as it goes, without keeping it.
//!
//! The types here make such structs as forgiving as reading a `Value` by index was: a field of the wrong type is
//! simply absent ([`Str`], [`Flag`], [`Num`]), a list that is not an array is empty ([`List`]), and an element that
//! is not an object is skipped ([`OrSkip`]). None of them ever keeps more than the text it was given.

use serde::de::value::{MapAccessDeserializer, SeqAccessDeserializer};
use serde::de::{self, Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::fmt;
use std::marker::PhantomData;

/// Accepts every scalar a JSON value can be and answers `None` for it; `visit_seq` and `visit_map` drain what
/// they are given. Each user overrides the one or two kinds it wants.
macro_rules! skip_scalars {
    ($out:ty) => {
        fn visit_bool<E: de::Error>(self, _: bool) -> Result<$out, E> {
            Ok(Default::default())
        }
        fn visit_i64<E: de::Error>(self, _: i64) -> Result<$out, E> {
            Ok(Default::default())
        }
        fn visit_f64<E: de::Error>(self, _: f64) -> Result<$out, E> {
            Ok(Default::default())
        }
        fn visit_unit<E: de::Error>(self) -> Result<$out, E> {
            Ok(Default::default())
        }
        fn visit_none<E: de::Error>(self) -> Result<$out, E> {
            Ok(Default::default())
        }
    };
}

fn drain_seq<'de, A: SeqAccess<'de>>(mut seq: A) -> Result<(), A::Error> {
    while seq.next_element::<IgnoredAny>()?.is_some() {}
    Ok(())
}

fn drain_map<'de, A: MapAccess<'de>>(mut map: A) -> Result<(), A::Error> {
    while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
    Ok(())
}

/// A string, or `None` when the value is anything else.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Str(pub Option<String>);

impl Str {
    /// The text, or `""`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_deref().unwrap_or("")
    }
}

impl<'de> Deserialize<'de> for Str {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Str;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any JSON value")
            }
            skip_scalars!(Str);
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Str, E> {
                Ok(Str(None))
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<Str, E> {
                Ok(Str(Some(s.to_owned())))
            }
            fn visit_string<E: de::Error>(self, s: String) -> Result<Str, E> {
                Ok(Str(Some(s)))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Str, A::Error> {
                drain_seq(seq).map(|()| Str(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Str, A::Error> {
                drain_map(map).map(|()| Str(None))
            }
        }
        d.deserialize_any(V)
    }
}

/// `true` only when the value is the JSON `true`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flag(pub bool);

impl<'de> Deserialize<'de> for Flag {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Flag;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_bool<E: de::Error>(self, b: bool) -> Result<Flag, E> {
                Ok(Flag(b))
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Flag, E> {
                Ok(Flag(false))
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Flag, E> {
                Ok(Flag(false))
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Flag, E> {
                Ok(Flag(false))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Flag, E> {
                Ok(Flag(false))
            }
            fn visit_none<E: de::Error>(self) -> Result<Flag, E> {
                Ok(Flag(false))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Flag, E> {
                Ok(Flag(false))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Flag, A::Error> {
                drain_seq(seq).map(|()| Flag(false))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Flag, A::Error> {
                drain_map(map).map(|()| Flag(false))
            }
        }
        d.deserialize_any(V)
    }
}

/// A whole number that fits a `u64`, or `None`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Num(pub Option<u64>);

impl<'de> Deserialize<'de> for Num {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Num;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any JSON value")
            }
            skip_scalars!(Num);
            fn visit_u64<E: de::Error>(self, n: u64) -> Result<Num, E> {
                Ok(Num(Some(n)))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Num, E> {
                Ok(Num(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Num, A::Error> {
                drain_seq(seq).map(|()| Num(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Num, A::Error> {
                drain_map(map).map(|()| Num(None))
            }
        }
        d.deserialize_any(V)
    }
}

/// A `T` read from an object, or `None` when the value is not an object.
#[derive(Debug, Clone, PartialEq)]
pub struct OrSkip<T>(pub Option<T>);

impl<T> Default for OrSkip<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for OrSkip<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = OrSkip<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any JSON value")
            }
            skip_scalars!(OrSkip<T>);
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<OrSkip<T>, E> {
                Ok(OrSkip(None))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<OrSkip<T>, E> {
                Ok(OrSkip(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<OrSkip<T>, A::Error> {
                drain_seq(seq).map(|()| OrSkip(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<OrSkip<T>, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(|t| OrSkip(Some(t)))
            }
        }
        d.deserialize_any(V(PhantomData))
    }
}

/// The elements of an array, or `None` when the value is not an array.
#[derive(Debug, Clone, PartialEq)]
pub struct List<T>(pub Option<Vec<T>>);

impl<T> Default for List<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T> List<T> {
    /// The elements, empty when the value was not an array.
    #[must_use]
    pub fn items(&self) -> &[T] {
        self.0.as_deref().unwrap_or(&[])
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for List<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = List<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any JSON value")
            }
            skip_scalars!(List<T>);
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<List<T>, E> {
                Ok(List(None))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<List<T>, E> {
                Ok(List(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<List<T>, A::Error> {
                Vec::<T>::deserialize(SeqAccessDeserializer::new(seq)).map(|v| List(Some(v)))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<List<T>, A::Error> {
                drain_map(map).map(|()| List(None))
            }
        }
        d.deserialize_any(V(PhantomData))
    }
}

/// The first `N` elements of an array; the rest are read past without being kept. Not an array: an error.
#[derive(Debug, Clone, PartialEq)]
pub struct Capped<T, const N: usize>(pub Vec<T>);

impl<'de, T: Deserialize<'de>, const N: usize> Deserialize<'de> for Capped<T, N> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T, const N: usize>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for V<T, N> {
            type Value = Capped<T, N>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an array")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Capped<T, N>, A::Error> {
                let mut out = Vec::new();
                while out.len() < N {
                    match seq.next_element::<T>()? {
                        Some(t) => out.push(t),
                        None => return Ok(Capped(out)),
                    }
                }
                drain_seq(seq).map(|()| Capped(out))
            }
        }
        d.deserialize_seq(V::<T, N>(PhantomData))
    }
}

/// One entry of a list of names: a string, or an object whose `id`, `name`, `voice_id` or `voice` (the first that
/// is a string) is the name.
#[derive(Debug, Default)]
struct NameItem(Option<String>);

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct NameFields {
    id: Str,
    name: Str,
    voice_id: Str,
    voice: Str,
}

impl<'de> Deserialize<'de> for NameItem {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = NameItem;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any JSON value")
            }
            skip_scalars!(NameItem);
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<NameItem, E> {
                Ok(NameItem(None))
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<NameItem, E> {
                Ok(NameItem(Some(s.to_owned())))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<NameItem, A::Error> {
                drain_seq(seq).map(|()| NameItem(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<NameItem, A::Error> {
                let f = NameFields::deserialize(MapAccessDeserializer::new(map))?;
                Ok(NameItem(
                    [f.id, f.name, f.voice_id, f.voice]
                        .into_iter()
                        .find_map(|s| s.0),
                ))
            }
        }
        d.deserialize_any(V)
    }
}

/// A list of names as servers send them: a plain array, or an object holding one under `voices`, `data` or
/// `models` (the first of those that is an array).
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct NameLists {
    voices: List<NameItem>,
    data: List<NameItem>,
    models: List<NameItem>,
}

struct NameDoc(Vec<NameItem>);

impl<'de> Deserialize<'de> for NameDoc {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = NameDoc;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an array or an object")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<NameDoc, A::Error> {
                Vec::<NameItem>::deserialize(SeqAccessDeserializer::new(seq)).map(NameDoc)
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<NameDoc, A::Error> {
                let l = NameLists::deserialize(MapAccessDeserializer::new(map))?;
                Ok(NameDoc(
                    [l.voices, l.data, l.models]
                        .into_iter()
                        .find_map(|l| l.0)
                        .unwrap_or_default(),
                ))
            }
        }
        d.deserialize_any(V)
    }
}

/// The names in a list a server returns (see [`NameDoc`]): no empty names and none over 128 bytes, sorted, without
/// repeats, at most 1,000.
///
/// # Errors
/// The text is not JSON, or is neither an array nor an object.
pub fn names(raw: &[u8]) -> Result<Vec<String>, serde_json::Error> {
    let doc: NameDoc = serde_json::from_slice(raw)?;
    let mut names: Vec<String> = doc
        .0
        .into_iter()
        .filter_map(|n| n.0)
        .filter(|n| !n.is_empty() && n.len() <= 128)
        .collect();
    names.sort();
    names.dedup();
    names.truncate(1000);
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize, Default, Debug)]
    #[serde(default)]
    struct Sample {
        s: Str,
        f: Flag,
        n: Num,
        l: List<OrSkip<Inner>>,
    }

    #[derive(serde::Deserialize, Default, Debug, PartialEq)]
    #[serde(default)]
    struct Inner {
        a: Str,
    }

    // REQ-NFR-116: a field of the wrong type reads as absent, as indexing a `Value` did, instead of failing.
    #[test]
    fn a_field_of_the_wrong_type_reads_as_absent() {
        let ok: Sample = serde_json::from_str(
            r#"{"s":"x","f":true,"n":7,"l":[{"a":"y"},3,"z",[1],{"b":{}}],"other":[{}]}"#,
        )
        .unwrap();
        assert_eq!(ok.s.as_str(), "x");
        assert!(ok.f.0);
        assert_eq!(ok.n.0, Some(7));
        let l: Vec<_> =
            ok.l.items()
                .iter()
                .map(|e| e.0.as_ref().map(|i| i.a.as_str().to_owned()))
                .collect();
        assert_eq!(l, [Some("y".into()), None, None, None, Some(String::new())]);
        let odd: Sample =
            serde_json::from_str(r#"{"s":1,"f":"yes","n":-1,"l":{"a":"b"}}"#).unwrap();
        assert_eq!(
            (odd.s.0, odd.f.0, odd.n.0, odd.l.0),
            (None, false, None, None)
        );
        let nulls: Sample =
            serde_json::from_str(r#"{"s":null,"f":null,"n":null,"l":null}"#).unwrap();
        assert!(nulls.s.0.is_none() && nulls.l.0.is_none());
    }

    // REQ-NFR-116: a capped list keeps its first elements and reads past the rest.
    #[test]
    fn a_capped_list_keeps_only_its_first_elements() {
        let c: Capped<u8, 2> = serde_json::from_str("[1, 2, 3, {\"a\": [4]}]").unwrap();
        assert_eq!(c.0, [1, 2]);
        let short: Capped<u8, 2> = serde_json::from_str("[1]").unwrap();
        assert_eq!(short.0, [1]);
        assert!(serde_json::from_str::<Capped<u8, 2>>("{}").is_err());
    }

    // REQ-NFR-116: names come from a plain array or the first array among voices, data and models.
    #[test]
    fn names_are_read_from_every_shape_a_server_uses() {
        assert_eq!(names(br#"["b","a","a"]"#).unwrap(), ["a", "b"]);
        assert_eq!(
            names(br#"{"voices":[{"id":"x"},{"name":"y"},{"voice_id":"z"},{"voice":"w"}]}"#)
                .unwrap(),
            ["w", "x", "y", "z"]
        );
        assert_eq!(
            names(br#"{"models":["m"],"data":[{"id":"d","name":"n"}],"object":"list"}"#).unwrap(),
            ["d"]
        );
        assert_eq!(
            names(br#"{"voices":"none","models":["m"]}"#).unwrap(),
            ["m"]
        );
        assert_eq!(
            names(br#"{"data":[{"id":1,"name":"by-name"}]}"#).unwrap(),
            ["by-name"]
        );
        assert!(names(br#"{"error":"no"}"#).unwrap().is_empty());
        assert!(names(br#"[1, 2, {"other": "x"}, ""]"#).unwrap().is_empty());
        assert!(names(b"7").is_err());
        assert!(names(b"not json").is_err());
    }
}
