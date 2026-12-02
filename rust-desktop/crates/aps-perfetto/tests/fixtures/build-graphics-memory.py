"""Regenerate local synthetic Winscope fixtures with the vendored schema's field IDs."""
from pathlib import Path
import struct


def varint(n):
    out = bytearray()
    while n > 127:
        out.append((n & 127) | 128)
        n >>= 7
    return bytes(out) + bytes([n])


def field(n, x):
    if isinstance(x, int):
        return varint(n << 3) + varint(x)
    if isinstance(x, str):
        x = x.encode()
    return varint(n << 3 | 2) + varint(len(x)) + x


def msg(*pairs):
    return b"".join(field(n, x) for n, x in pairs)


def layer(id, uid, name):
    return field(1, msg((1, id), (2, name), (53, uid)))


def snap(ts, layers, missed=0, sequence=10):
    proto = b"\x09" + struct.pack("<Q", ts) + msg((3, layers), (6, missed))
    return field(1, msg((8, ts), (10, sequence), (93, proto)))


def tx(ts, add=None, destroy=None, changes=()):
    q = field(1, ts)
    if add is not None:
        q += field(4, msg((1, add), (2, "Same name")))
    if destroy is not None:
        q += field(5, destroy)
    for id, buf in changes:
        # Submitter is intentionally unrelated to the owner UID.
        data = msg((1, buf), (2, 80), (3, 60))
        q += field(3, msg((1, 50), (2, 10051), (6, ts), (7, msg((1, id), (22, data)))))
    return field(1, msg((8, ts), (10, 10), (94, q)))


same_id = 0xF00000000000D00D
trace = (
    tx(100, add=1)
    + tx(101, add=2)
    + tx(102, add=3)
    + snap(103, layer(1, 10030, "Same name") + layer(2, 10031, "Same name"))
    + tx(104, changes=[(1, same_id), (2, same_id), (3, 99)])
    + tx(105, changes=[(1, same_id)])
    + tx(106, destroy=1)
    + tx(107, add=1)
    + tx(108, add=4)
    + snap(109, layer(1, 10030, "Reused") + layer(4, 10030, "Open"))
    + tx(110, changes=[(1, 71), (4, 72)])
    + snap(111, layer(1, 10030, "Reused") + layer(4, 10030, "Open"))
    + tx(112, destroy=1)
    + tx(113, destroy=2)
    + tx(114, destroy=9)
)
dest = Path(__file__).parent
(dest / "graphics-memory.pftrace").write_bytes(trace)
(dest / "graphics-memory-loss.pftrace").write_bytes(trace + snap(115, layer(1, 10030, "Sparse"), 2))
(dest / "graphics-memory-ambiguous.pftrace").write_bytes(trace + snap(115, layer(1, 10030, "Other"), sequence=11))

# Fixture app atrace slices share the same clock/trace as the Winscope layer.
token = "0123456789abcdef"
fixture_pid = 187
fixture_uid = 10030


def app_trace(events):
    tree = field(1, msg((1, fixture_pid), (3, "com.aps.memorygraphicsfixture"), (5, fixture_uid)))
    process = field(1, msg((8, 90), (2, tree)))
    bundle = field(1, 0)
    for ts, label in events:
        for at, line in ((ts, f"B|{fixture_pid}|aps.gfx.v1:{label}"), (ts + 1, "E")):
            bundle += field(2, msg((1, at), (2, fixture_pid), (3, field(2, line))))
    return process + field(1, field(1, bundle))


breadcrumb = app_trace(
    [
        (101, f"decode:{token}:decode_image"),
        (109, f"surface_create:{token}:create_surface"),
        (121, f"texture_upload:{token}:upload_texture"),
        (128, f"surface_submit:{token}:submit_frame"),
        (146, f"surface_destroy:{token}:destroy_surface"),
    ]
)
fixture_layer = (
    tx(100, add=21)
    + tx(108, add=99)
    + snap(117, layer(99, fixture_uid, f"APS-Gfx-{token}#99"))
    + tx(130, changes=[(99, 122)])
    + snap(138, layer(99, fixture_uid, f"APS-Gfx-{token}#99"))
    + tx(151, destroy=99)
    + tx(159, destroy=21)
)
(dest / "graphics-memory-fixture-app.pftrace").write_bytes(breadcrumb + fixture_layer)
(dest / "graphics-memory-fixture-snapshots.pftrace").write_bytes(
    breadcrumb
    + snap(100, layer(21, fixture_uid, "Other"))
    + snap(117, layer(99, fixture_uid, f"APS-Gfx-{token}#99"))
    + snap(138, layer(99, fixture_uid, f"APS-Gfx-{token}#99"))
    + snap(159, layer(21, fixture_uid, "Other"))
)
(dest / "graphics-memory-fixture-conflict.pftrace").write_bytes(
    breadcrumb
    + snap(100, layer(21, fixture_uid, "Other"), sequence=11)
    + snap(117, layer(99, fixture_uid, f"APS-Gfx-{token}#99"))
    + snap(138, layer(99, fixture_uid, f"APS-Gfx-{token}#99"), sequence=11)
    + snap(159, layer(21, fixture_uid, "Other"))
)
