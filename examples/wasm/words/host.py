"""Call `top_words` of the word-count component on a text file.

    python host.py <component.wasm> <text file> [limit]
"""

import pathlib
import sys

from wasmtime import Store, WasiConfig
from wasmtime.component import Component, Linker

INTERFACE = "avocet:main/exports@0.1.0"


def main():
    component, text_file = sys.argv[1:3]
    limit = int(sys.argv[3]) if len(sys.argv) > 3 else 5

    store = Store()
    wasi = WasiConfig()
    wasi.inherit_stdout()
    store.set_wasi(wasi)
    linker = Linker(store.engine)
    linker.add_wasip2()
    instance = linker.instantiate(store, Component.from_file(store.engine, component))

    interface = instance.get_export_index(store, INTERFACE)
    top_words = instance.get_func(store, instance.get_export_index(store, "top-words", interface))

    text = pathlib.Path(text_file).read_text(encoding="utf-8")
    entries = top_words(store, text, limit)
    top_words.post_return(store)  # the component frees the result
    for entry in entries:
        print(f"{entry.word}: {entry.count}")


if __name__ == "__main__":
    main()
