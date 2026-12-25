GIB = 1 << 30
NANO = 1_000_000_000

BUSES = [
    ("atlas", "amd64", 16, 64, "EPYC-class 16-core", "nvme"),
    ("birch", "amd64", 16, 64, "EPYC-class 16-core", "nvme"),
    ("cedar", "amd64", 8, 32, "Xeon-class 8-core", "ssd"),
    ("dune", "arm64", 10, 32, "Arm 10-core", "nvme"),
    ("ember", "arm64", 10, 32, "Arm 10-core", "nvme"),
    ("fern", "arm64", 8, 16, "Arm 8-core", "ssd"),
]

CARGO_TEST = [
    (0.00, "stdout", "   Compiling shop-api v0.9.2 (/work)\n"),
    (0.51, "stdout", "   Compiling shop-api-macros v0.9.2 (/work/macros)\n"),
    (1.02, "stdout", "    Finished test [unoptimized + debuginfo] target(s) in 1.3s\n"),
    (1.10, "stdout", "     Running unittests src/lib.rs (target/debug/deps/shop_api-3f9a1c)\n"),
    (1.36, "stdout", "\nrunning 6 tests\n"),
    (1.53, "stdout", "test cart::adds_item ... ok\n"),
    (1.70, "stdout", "test cart::removes_item ... ok\n"),
    (1.87, "stdout", "test cart::totals_with_tax ... ok\n"),
    (2.21, "stdout", "test orders::rejects_empty_cart ... ok\n"),
    (2.55, "stdout", "test orders::reserves_stock ... ok\n"),
    (2.89, "stdout", "test pricing::rounds_half_up ... ok\n"),
    (3.06, "stdout", "\ntest result: ok. 6 passed; 0 failed; 0 ignored; finished in 1.71s\n\n"),
    (3.32, "stdout", "     Running tests/integration.rs (target/debug/deps/integration-7b20e4)\n"),
    (3.57, "stdout", "\nrunning 4 tests\n"),
    (3.91, "stdout", "test checkout_flow ... ok\n"),
    (4.42, "stdout", "test refund_flow ... ok\n"),
    (5.02, "stdout", "test inventory_sync ... ok\n"),
    (5.44, "stdout", "test webhook_retries ... ok\n"),
    (5.61, "stdout", "\ntest result: ok. 4 passed; 0 failed; 0 ignored; finished in 2.38s\n\n"),
    (5.87, "stdout", "   Doc-tests shop-api\n"),
    (6.12, "stdout", "\ntest result: ok. 0 passed; 0 failed; 0 ignored\n"),
]

FILLER = {
    "cargo": [
        "   Compiling serde v1.0.210\n",
        "   Compiling tokio v1.40.0\n",
        "   Compiling billing-core v0.4.1 (/work)\n",
        "    Finished release [optimized] target(s) in 1m 58s\n",
    ],
    "npm": [
        "> web-store@2.3.0 build\n",
        "vite v5.4.2 building for production...\n",
        "transforming (412) src/pages/Checkout.tsx\n",
        "dist/assets/index-9d41.js  184.20 kB\n",
    ],
    "go": [
        "ok  \tshop-api/internal/cart\t0.412s\n",
        "ok  \tshop-api/internal/orders\t1.083s\n",
    ],
    "pytest": [
        ".......................                                  [ 63%]\n",
        "..........F\n",
        "FAILED tests/test_billing.py::test_close_period - AssertionError\n",
        "1 failed, 24 passed in 6.82s\n",
    ],
    "mdbook": [
        " INFO Book building has started\n",
        " INFO Running the html backend\n",
        " INFO HTML book written to `./book`\n",
    ],
}


def ticket_for(short, created):
    stamp = "%012x" % (0x019B3E000000 + 600_000 + int(created * 1000))
    return "%s-%s-7000-8000-0000%s" % (stamp[:8], stamp[8:], short)


def passenger(short, project, argv, image, arch, bus, cpus, mem, created, started, finished, outcome, lines, reason=None, parcels=None, starting=None):
    return dict(
        id=ticket_for(short, created),
        short=short,
        project=project,
        argv=argv,
        image=image,
        arch=arch,
        bus=bus,
        cpus=cpus,
        mem=mem,
        created=created,
        starting=starting,
        started=started,
        finished=finished,
        outcome=outcome,
        lines=lines,
        reason=reason,
        parcels=parcels or [],
    )


def spread(kind, started, finished):
    lines = FILLER[kind]
    span = (finished if finished is not None else started + 400) - started
    return [(span * (i + 1) / (len(lines) + 1), "stdout", text) for i, text in enumerate(lines)]


PASSENGERS = [
    passenger("a1f3c9d2", "billing", ["cargo", "build", "--release"], "rust", "amd64", "atlas", 6, 12, -140, -138, 16.0, ("succeeded", 0), spread("cargo", -138, 16.0)),
    passenger("b72e04c8", "web-store", ["npm", "run", "build"], "node", "amd64", "birch", 4, 8, -60, -58, None, None, spread("npm", -58, None)),
    passenger("c05d8a31", "docs-site", ["mdbook", "build"], "rust", "arm64", "dune", 2, 4, -32, -31, 9.5, ("succeeded", 0), spread("mdbook", -31, 9.5)),
    passenger("d9460be7", "shop-api", ["go", "test", "./..."], "go", "arm64", "ember", 4, 8, -78, -76, None, None, spread("go", -76, None)),
    passenger("e3188f5a", "billing", ["pytest", "-q", "-x"], "python", "arm64", "fern", 2, 4, -19, -18, 11.0, ("failed", 1), spread("pytest", -18, 11.0)),
    passenger("f60c27d4", "web-store", ["npm", "test", "--", "--ci"], "node", "amd64", "birch", 2, 4, -50, -49, None, None, spread("npm", -49, None)),
    passenger(
        "0a8be5c1", "mobile-app", ["cargo", "clippy", "--all-targets"], "rust", "amd64", "atlas", 4, 8, -22, 7.5, 40.0, ("succeeded", 0), spread("cargo", 7.5, 40.0),
        reason="waiting for 4 CPUs: atlas has 2.5 free, birch has 1.5 free, cedar is full",
    ),
    passenger("17d2a9f0", "shop-api", ["cargo", "fmt", "--check"], "rust", "amd64", "atlas", 1, 2, -250, -249, -241, ("succeeded", 0), [(2, "stdout", "formatting is clean\n")]),
    passenger("28c4b63e", "web-store", ["npm", "run", "lint"], "node", "amd64", "birch", 2, 4, -330, -329, -304, ("succeeded", 0), [(8, "stdout", "0 problems (0 errors, 0 warnings)\n")]),
    passenger("39e5d71b", "docs-site", ["mdbook", "test"], "rust", "arm64", "dune", 2, 4, -420, -419, -392, ("succeeded", 0), [(8, "stdout", "all doc tests passed\n")]),
    passenger(
        "4bf6e820", "shop-api", ["cargo", "test", "-p", "shop-api", "--features", "integration"], "rust", "amd64", "cedar", 4, 8, 1.5, 5.0, 11.9, ("succeeded", 0), CARGO_TEST,
        reason="waiting for a free seat on an amd64 bus",
        parcels=[dict(id="parcel-1", name="target/junit.xml", size=18432, sha256="9c1e5b7a3d20f48e6b91c7a4d3e85f0a2b64c9d17e3a5f80b2d4c6e9a1f37d5b")],
        starting=3.5,
    ),
]
