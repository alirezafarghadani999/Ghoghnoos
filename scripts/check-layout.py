"""Reference geometry/state checks for DashboardView.slint (not a Slint runtime test)."""
from itertools import product


def geometry(width, preferred, hidden, focus, tool, editing, picking):
    required = tool or editing or picking
    board = not hidden or required
    source = not focus or not board or picking
    limit = max(320, width - 72 - 8 - 620)
    source_width = 0 if not source else width - 72 if not board else min(max(preferred, 320), limit)
    splitter = 8 if source and board else 0
    board_x = 72 + source_width + splitter
    board_width = width - board_x if board else width - 72
    assert source or board
    assert not required or board
    assert not picking or source
    assert not board or board_width >= 620
    assert not source or source_width >= 320
    assert 72 + source_width + splitter + (board_width if board else 0) == width
    return source, board, source_width, board_width


def toggle_board(hidden, focus, required):
    if required:
        return hidden, focus
    return (False, focus) if hidden else (True, False)


def toggle_source(hidden, focus, required, picking):
    if picking:
        return hidden, focus
    board = not hidden or required
    source = not focus or not board or picking
    return (False, True) if not board else (hidden, source)


count = 0
for width, preferred, hidden, focus, tool, editing, picking in product(
    (1024, 1100, 1280, 1440, 1920, 2560, 3840),
    (250, 320, 360, 500, 900, 2000),
    (False, True), (False, True), (False, True), (False, True), (False, True)
):
    geometry(width, preferred, hidden, focus, tool, editing, picking)
    required = tool or editing or picking
    h, f = toggle_board(hidden, focus, required)
    geometry(width, preferred, h, f, tool, editing, picking)
    h, f = toggle_source(hidden, focus, required, picking)
    geometry(width, preferred, h, f, tool, editing, picking)
    count += 3

# Explicit everyday flow: split -> source only -> board only -> split.
h, f = toggle_board(False, False, False)
assert (h, f) == (True, False)
h, f = toggle_source(h, f, False, False)
assert (h, f) == (False, True)
h, f = toggle_source(h, f, False, False)
assert (h, f) == (False, False)
# A tool temporarily reveals the board without losing the requested layout.
assert geometry(1280, 360, True, False, True, False, False)[:2] == (True, True)
assert geometry(1280, 360, True, False, False, False, False)[:2] == (True, False)
print(f"PASS: {count} reference layout/transition cases + explicit focus/tool flows")
