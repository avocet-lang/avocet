// Loads the core module of the word-count package. A browser does not run a component, so this
// file does what a component host does: it passes values through linear memory in the layout of
// the canonical ABI.

const TOP_WORDS = "avocet:main/exports@0.1.0#top-words";

/** `print` receives the text that the program writes with `print` and `println`. */
export async function load(url, print) {
  const response = await fetch(url);
  if (!response.ok) throw new Error(`${url}: HTTP ${response.status}`);

  let exports;
  const view = () => new DataView(exports.memory.buffer); // growing the memory replaces its buffer
  const readText = (at, length) =>
    new TextDecoder().decode(new Uint8Array(exports.memory.buffer, at, length));

  // The only function of WASI that the module imports.
  const fd_write = (_fd, buffers, count, written) => {
    let total = 0;
    for (let i = 0; i < count; i++) {
      const at = view().getUint32(buffers + i * 8, true);
      const length = view().getUint32(buffers + i * 8 + 4, true);
      print(readText(at, length));
      total += length;
    }
    view().setUint32(written, total, true);
    return 0;
  };

  const bytes = await response.arrayBuffer();
  const { instance } = await WebAssembly.instantiate(bytes, {
    wasi_snapshot_preview1: { fd_write },
  });
  exports = instance.exports;

  return {
    main: () => exports._start(),

    /** Returns `[{ word, count }]`. */
    topWords(text, limit) {
      // The callee frees the argument.
      const argument = new TextEncoder().encode(text);
      const pointer = exports.cabi_realloc(0, 0, 1, argument.length);
      new Uint8Array(exports.memory.buffer).set(argument, pointer);

      // The result is the address of a list: its elements' address and their number.
      const result = exports[TOP_WORDS](pointer, argument.length, BigInt(limit));
      const elements = view().getUint32(result, true);
      const length = view().getUint32(result + 4, true);

      // record word-count { word: string, count: s64 } takes 16 bytes.
      const entries = [];
      for (let at = elements; at < elements + length * 16; at += 16) {
        const word = readText(view().getUint32(at, true), view().getUint32(at + 4, true));
        entries.push({ word, count: view().getBigInt64(at + 8, true) });
      }
      exports[`cabi_post_${TOP_WORDS}`](result); // the module frees the result
      return entries;
    },
  };
}
