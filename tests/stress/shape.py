"""The shape of one recorded run of 180 messages: kinds and counts only, no text and no name.
`answer` rows and rows with no kind go in as `notification` (`ingest` takes no `answer`).
Arrival times are drawn from the seed, over one day, in bursts like a working day."""

KINDS = (["report"] * 44 + ["notification"] * (39 + 23 + 18) + ["decision"] * 31
         + ["blocked"] * 21 + ["error"] * 3 + ["urgent"])


def day(rng, scale=1):
    """[(second of the day, kind)], sorted. `scale` multiplies the messages."""
    kinds = KINDS * scale
    rng.shuffle(kinds)
    times = []
    while len(times) < len(kinds):
        start = rng.uniform(0, 86000)
        times += [start + rng.uniform(0, 300) for _ in range(rng.randint(1, 6))]
    return list(zip(sorted(times[: len(kinds)]), kinds))
