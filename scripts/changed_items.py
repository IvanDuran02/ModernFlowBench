"""Find the functions, types and other items of a source file that differ between two versions.

Items are compared by content, so a deletion counts too. Comments, layout and the order of items do not.
The statements of a Python file outside its functions and classes run in order, so they are compared as one list.
What this cannot read or place counts as a change of the whole file, so that the check of
the known mistakes runs too much rather than too little."""

import ast
import re
from bisect import bisect_left
from collections import defaultdict
from pathlib import Path
from typing import NamedTuple


class Item(NamedTuple):
    key: tuple  # The kind and the name, the same in both versions.
    start: int
    end: int
    own: str  # What is compared. For a container that is its head, without the items in it.
    inner: list = []
    test: bool = False


# A comment can hold quotes and a string can hold slashes, so look for both at once.
TOKEN = re.compile(
    r'//[^\n]*|(?P<block>/\*)|(?P<literal>\b(?:br|cr|r)(?P<hash>#*)".*?"(?P=hash)|"(?:\\.|[^"\\])*"'
    r"|'(?:\\(?:u\{[^}]*\}|x..|.)|[^\\'\n])')", re.S)
ITEM = re.compile(
    r"(?:pub(?:\s*\([^)]*\))?\s+)?"
    r'(?:(?:default|async|unsafe|const(?=\s+(?:fn|unsafe|async|extern)\b)|extern\s*(?:"\s*")?(?=\s*(?:fn|unsafe)\b))\s+)*'
    r"(?P<kind>(?:fn|struct|enum|union|impl|mod|const|static|trait|type|use|extern)\b|macro_rules!|[\w:]+!)\s*(?P<name>\w*)")
NAMED = {"fn", "struct", "enum", "union", "const", "static", "type", "macro_rules!", "mod"}
# Any other item of the file can depend on one of these, as on a macro. A module counts if it is in another file.
WIDE = {"const", "static", "type", "use", "attribute", "mod"}


def rust(text):
    """List the items of a file. Every character outside comments belongs to one of them."""
    bare, literals, at = "", [], 0
    while token := TOKEN.search(text, at):
        end = token.end()
        depth = 1 if token["block"] else 0
        while depth:  # Comments can be nested.
            mark = re.compile(r"/\*|\*/").search(text, end)
            if not mark:
                raise ValueError("open comment")
            depth += 1 if mark[0] == "/*" else -1
            end = mark.end()
        blank = " " * (end - token.start())
        if token["literal"]:
            literals.append((token.start(), token["literal"]))
            blank = f'"{blank[2:]}"'
        bare += text[at:token.start()] + blank
        at = end
    bare += text[at:]

    def content(start, end):
        found = literals[bisect_left(literals, (start,)):bisect_left(literals, (end,))]
        return "\n".join([" ".join(bare[start:end].split()), *(literal for _, literal in found)])

    def close(at):
        depth = 0
        while True:
            depth += (bare[at] in "([{") - (bare[at] in ")]}")
            at += 1
            if depth == 0:
                return at

    def skip(at, end):
        while at < end and bare[at].isspace():
            at += 1
        return at

    def parse(at, end):
        items = []
        while (start := skip(at, end)) < end:
            at = start
            while bare[at] == "#" and bare[at + 1] != "!":
                at = skip(close(bare.index("[", at)), end)
            if bare[at] == "#":
                at = close(bare.index("[", at))
                items.append(Item(("attribute", content(start, at)), start, at, ""))
                continue
            item = ITEM.match(bare, at, end)
            if not item:
                raise ValueError(f"unknown item: {bare[at:at + 60]}")
            kind = item["kind"]
            body, at = None, item.end("kind")
            while bare[at] != ";":
                if bare[at] == "{" and kind not in {"const", "static", "type", "use"}:
                    body, at = at, close(at) - 1
                    break
                at = close(at) if bare[at] in "([{" else at + 1
            at += 1
            if at > end:
                raise ValueError("item without an end")
            head = content(item.start("kind"), at if body is None else body)
            key = (kind, item["name"] if kind in NAMED else head)
            if body is not None and kind in {"impl", "trait", "mod", "extern"}:
                items.append(Item(key, start, at, content(start, body), parse(body + 1, at - 1)))
            else:
                test = kind == "fn" and re.search(r"#\[test\]", bare[start:item.start()]) is not None
                items.append(Item(key, start, at, content(start, at), test=test))
        return items

    return parse(0, len(text))


def python(text):
    starts = [0, *(line.end() for line in re.finditer("\n", text)), len(text)]

    def parse(nodes):
        for node in nodes:
            first = min([node.lineno, *(part.lineno for part in getattr(node, "decorator_list", []))])
            place = starts[first - 1], starts[node.end_lineno]
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                yield Item(("fn", node.name), *place, ast.dump(node))
            elif isinstance(node, ast.ClassDef):
                inner, node.body = list(parse(node.body)), []
                yield Item(("class", node.name), *place, ast.dump(node), inner)
            else:
                yield Item(("const", "statements"), *place, ast.dump(node))

    return list(parse(ast.parse(text).body))


def compare(before, after, around=None):
    """List the changed items of the new version. One that is gone counts for the item that it was in."""
    pairs = defaultdict(lambda: ([], []))
    for side, items in enumerate((before, after)):
        for item in items:
            pairs[item.key][side].append(item)
    found = []
    for (kind, name), (old, new) in pairs.items():
        if [item.own for item in old] == [item.own for item in new]:
            for one, two in zip(old, new):
                found += compare(one.inner, two.inner, two)
        elif kind.endswith("!") or kind in WIDE and not any(item.inner for item in old + new):
            raise ValueError(f"the whole file can depend on {kind} {name}")
        elif len(new) < len(old) and around is None:
            raise ValueError(f"{kind} {name} is gone")
        else:
            found += [around, *new] if len(new) < len(old) else new
    return found


def changed(path, old, new):
    """List the changed places of the new text as (start, end, whether it is only a test)."""
    read = {".rs": rust, ".py": python}.get(Path(path).suffix)
    try:
        if old is not None and read:
            return [(item.start, item.end, item.test) for item in compare(read(old), read(new))]
    except (ValueError, SyntaxError, IndexError, RecursionError):
        pass
    return [(0, len(new), False)]
