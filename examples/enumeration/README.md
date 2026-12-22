# `enumerate()` examples

These small programs show the eager `enumerate()` adapter over lists, ranges, strings and maps.
Every index starts at zero. List, range and string results follow source order; Map traversal order
is unspecified, so map examples aggregate values without depending on which entry receives an index.
String enumeration uses `str.chars()` and indexes Unicode scalar values.

Run a file from the repository root:

```sh
avocet test examples/enumeration/list.avo
avocet run examples/enumeration/list.avo
```

| File | Example |
| --- | --- |
| [list.avo](list.avo) | List order, zero-based indices, empty and one-element lists |
| [range.avo](range.avo) | Stepped ranges and eager adapter composition |
| [map.avo](map.avo) | Key-value entries with unspecified traversal order |
| [strings.avo](strings.avo) | Unicode scalar indexing through `str.chars()` |
| [nested.avo](nested.avo) | Independent indices in nested enumerations |
| [cow.avo](cow.avo) | Snapshot values after mutating the source list |
