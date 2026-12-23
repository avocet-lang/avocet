"""Check repository Markdown: relative links, heading anchors and document metadata.

Rules are described in docs/documentation-policy.md. Uses only the standard library.
"""

import pathlib
import re
import subprocess
import sys
import urllib.parse

ROOT = pathlib.Path(__file__).resolve().parent.parent
DOCS = ROOT / "docs"
KEYS = ("title", "id", "type", "status", "implementation", "since", "last-reviewed", "related")
TYPES = {"policy", "architecture", "design", "adr", "quality"}
STATUSES = {"draft", "review", "active", "deprecated", "superseded"}
IMPLEMENTATION = {"not-started", "partial", "complete", "verified", "not-applicable"}
REQUIRED_FOLDERS = ("architecture", "design", "adr", "quality")
DESIGN_SECTIONS = ("Invariants", "Implementation Status", "Related Documents")
# Folders whose README lists each document, including those in subfolders without a README.
INDEXED = (
    "architecture", "design", "rfcs", "adr", "roadmap", "guides", "reference", "quality",
    "reports", "spec", "templates", "archive", "hotfix",
)

LINK = re.compile(r"!?\[(?:[^\[\]]|\[[^\]]*\])*\]\(\s*(<[^>]+>|[^\s)]+(?:\([^)]*\)[^\s)]*)?)(?:\s+\"[^\"]*\")?\s*\)")
HEADING = re.compile(r"^ {0,3}(#{1,6})\s+(.*?)\s*#*\s*$")
FENCE = re.compile(r"^\s*(`{3,}|~{3,})")


def markdown_files():
    output = subprocess.run(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "*.md"],
        cwd=ROOT, check=True, capture_output=True,
    ).stdout.decode("utf-8")
    paths = {ROOT / name for name in output.split("\0") if name}
    return sorted(path for path in paths if path.is_file())


def prose_lines(text):
    """Yield (line number, line) outside fenced code blocks and front matter."""
    lines = text.splitlines()
    start = 0
    if lines and lines[0] == "---" and "---" in lines[1:]:
        start = lines.index("---", 1) + 1
    fence = None
    for number, line in enumerate(lines[start:], start + 1):
        match = FENCE.match(line)
        if fence:
            if match and match[1].startswith(fence) and not line.strip(" `~"):
                fence = None
            continue
        if match:
            fence = match[1]
            continue
        yield number, line


def slug(heading):
    """Return the anchor GitHub generates for a heading."""
    text = re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", heading)
    text = re.sub(r"<[^>]+>", "", text) if "`" not in text else text
    text = text.replace("`", "").replace("*", "").strip().lower()
    return re.sub(r"[^\w\- ]", "", text).replace(" ", "-")


def anchors(text):
    found = set(re.findall(r"<a\s+(?:id|name)=\"([^\"]+)\"", text))
    counts = {}
    for _, line in prose_lines(text):
        match = HEADING.match(line)
        if match:
            base = slug(match[2])
            count = counts.get(base, 0)
            counts[base] = count + 1
            found.add(f"{base}-{count}" if count else base)
    return found


def links(text):
    for number, line in prose_lines(text):
        line = re.sub(r"(`+)(?!`).*?(?<!`)\1(?!`)", lambda m: "x" * len(m[0]), line)
        for match in LINK.finditer(line):
            yield number, match[1].strip("<>")


def front_matter(text):
    """Parse the flat `key: value` front matter that the policy allows."""
    lines = text.splitlines()
    if not lines or lines[0] != "---" or "---" not in lines[1:]:
        return None
    values = {}
    for line in lines[1:lines.index("---", 1)]:
        key, separator, value = line.partition(":")
        if separator:
            values[key.strip()] = value.strip()
    return values


def check_links(path, texts, cache, errors):
    for number, target in links(texts[path]):
        if re.match(r"[a-zA-Z][a-zA-Z0-9+.-]*:", target) or target.startswith("//"):
            continue
        name, _, fragment = target.partition("#")
        name = urllib.parse.unquote(name.partition("?")[0])
        resolved = (path.parent / name).resolve() if name else path
        where = f"{path.relative_to(ROOT).as_posix()}:{number}"
        if not resolved.exists():
            errors.append(f"{where}: missing link target `{target}`")
            continue
        if fragment and resolved.suffix == ".md" and resolved.is_file():
            if resolved not in cache:
                cache[resolved] = anchors(texts.get(resolved) or resolved.read_text("utf-8"))
            if urllib.parse.unquote(fragment) not in cache[resolved]:
                errors.append(f"{where}: missing heading `{target}`")


def check_metadata(documents, errors):
    ids = {f"RFC-{path.name[:4]}": path for path in (DOCS / "rfcs").glob("[0-9]*.md")}
    parsed = {}
    for path, text in documents.items():
        relative = path.relative_to(DOCS)
        values = front_matter(text)
        name = path.relative_to(ROOT).as_posix()
        if relative.parts[0] in ("templates", "archive"):
            continue
        required = relative.parts[0] in REQUIRED_FOLDERS and path.name != "README.md"
        if values is None or (not required and "id" not in values):
            # The compact specifications carry their own front matter without a document ID.
            if required:
                errors.append(f"{name}: missing front matter")
            continue
        parsed[path] = values
        for key in KEYS:
            if not values.get(key):
                errors.append(f"{name}: missing `{key}`")
        for key, allowed in (("type", TYPES), ("status", STATUSES), ("implementation", IMPLEMENTATION)):
            if values.get(key) and values[key] not in allowed:
                errors.append(f"{name}: invalid {key} `{values[key]}`")
        if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", values.get("last-reviewed", "")):
            errors.append(f"{name}: `last-reviewed` must be YYYY-MM-DD")
        identifier = values.get("id")
        if identifier in ids:
            errors.append(f"{name}: duplicate id `{identifier}`")
        ids[identifier] = path
        if values.get("type") == "design":
            headings = {m[2] for _, line in prose_lines(text) if (m := HEADING.match(line))}
            for section in DESIGN_SECTIONS:
                if section not in headings:
                    errors.append(f"{name}: missing section `{section}`")
    for path, values in parsed.items():
        for identifier in values.get("related", "").strip("[]").split(","):
            identifier = identifier.strip()
            if identifier and identifier not in ids:
                errors.append(f"{path.relative_to(ROOT).as_posix()}: unknown related id `{identifier}`")


def check_indexes(documents, errors):
    for folder in INDEXED:
        readme = DOCS / folder / "README.md"
        if readme not in documents:
            errors.append(f"docs/{folder}/README.md: missing")
            continue
        listed = {
            (readme.parent / urllib.parse.unquote(target.partition("#")[0])).resolve()
            for _, target in links(documents[readme])
        }
        for path in documents:
            if path == readme or readme.parent not in path.parents:
                continue
            owner = next(p for p in path.parents if p / "README.md" in documents and p / "README.md" != path)
            if owner == readme.parent and path not in listed:
                errors.append(f"docs/{folder}/README.md: does not list `{path.relative_to(readme.parent).as_posix()}`")


def main():
    texts = {path: path.read_text("utf-8") for path in markdown_files()}
    documents = {path: text for path, text in texts.items() if DOCS in path.parents}
    errors = []
    cache = {}
    for path in texts:
        check_links(path, texts, cache, errors)
    check_metadata(documents, errors)
    check_indexes(documents, errors)
    for error in errors:
        print(error)
    print(f"Checked {len(texts)} Markdown files: {len(errors)} problem(s)")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(main())
