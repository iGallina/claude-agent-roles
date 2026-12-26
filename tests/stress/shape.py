"""The shape of one recorded run of 180 messages: kinds and counts only, no text and no name.
`answer` rows and rows with no kind go in as `notification` (`ingest` takes no `answer`).
The day scenario draws arrival times from the seed, over one day, in bursts like a working day.
The digest scenario uses the recorded timings (`RECORDED`, 3.5 days)."""

KINDS = (["report"] * 44 + ["notification"] * (39 + 23 + 18) + ["decision"] * 31
         + ["blocked"] * 21 + ["error"] * 3 + ["urgent"])


# (seconds after the first message, kind): the recorded timings, kept for the digest bar.
RECORDED = [
    (0, 'report'), (480, 'report'), (771, 'report'), (2461, 'decision'), (2525, 'report'),
    (2534, 'report'), (2894, 'report'), (3228, 'notification'), (3561, 'report'), (3767, 'notification'),
    (11479, 'report'), (11497, 'report'), (11594, 'report'), (11881, 'notification'), (11919, 'decision'),
    (11944, 'blocked'), (12200, 'decision'), (12655, 'notification'), (12671, 'notification'), (12901, 'blocked'),
    (12918, 'report'), (27056, 'decision'), (28285, 'decision'), (31914, 'decision'), (31928, 'report'),
    (39409, 'notification'), (39414, 'blocked'), (50705, 'notification'), (55424, 'notification'), (89624, 'notification'),
    (89930, 'blocked'), (93218, 'report'), (93319, 'report'), (93340, 'blocked'), (93539, 'notification'),
    (93583, 'blocked'), (93803, 'decision'), (94267, 'decision'), (96797, 'error'), (96816, 'report'),
    (96882, 'report'), (97025, 'notification'), (97270, 'decision'), (98899, 'blocked'), (98954, 'decision'),
    (99060, 'report'), (99119, 'blocked'), (99182, 'report'), (99486, 'decision'), (99487, 'report'),
    (99671, 'error'), (99821, 'report'), (100110, 'report'), (100497, 'decision'), (101242, 'report'),
    (101495, 'report'), (101513, 'decision'), (101896, 'decision'), (101935, 'report'), (102688, 'error'),
    (102704, 'report'), (102750, 'notification'), (102829, 'report'), (105149, 'report'), (106669, 'report'),
    (106799, 'report'), (107104, 'report'), (108833, 'blocked'), (109106, 'report'), (109402, 'report'),
    (110097, 'urgent'), (111295, 'report'), (125809, 'notification'), (125882, 'blocked'), (126105, 'blocked'),
    (141825, 'notification'), (142221, 'blocked'), (142469, 'decision'), (142490, 'report'), (143212, 'report'),
    (174313, 'report'), (176026, 'notification'), (176601, 'decision'), (176895, 'notification'), (181934, 'notification'),
    (183607, 'notification'), (184805, 'report'), (185067, 'decision'), (185091, 'blocked'), (185170, 'decision'),
    (185463, 'decision'), (186276, 'blocked'), (186335, 'notification'), (186362, 'report'), (186429, 'report'),
    (186573, 'notification'), (186862, 'blocked'), (186969, 'decision'), (186992, 'decision'), (187373, 'notification'),
    (187646, 'notification'), (187667, 'notification'), (189813, 'notification'), (198220, 'notification'), (198744, 'decision'),
    (199379, 'notification'), (200837, 'report'), (206766, 'notification'), (209525, 'notification'), (212209, 'notification'),
    (212219, 'blocked'), (219950, 'notification'), (228225, 'notification'), (262426, 'notification'), (269473, 'notification'),
    (270380, 'decision'), (271349, 'notification'), (271661, 'decision'), (271759, 'blocked'), (272130, 'decision'),
    (275259, 'blocked'), (275709, 'report'), (275943, 'notification'), (277248, 'decision'), (279158, 'blocked'),
    (279202, 'blocked'), (280354, 'notification'), (282566, 'notification'), (282608, 'notification'), (283428, 'notification'),
    (284309, 'notification'), (291706, 'notification'), (291717, 'notification'), (291770, 'notification'), (292087, 'notification'),
    (292188, 'notification'), (292236, 'notification'), (294447, 'notification'), (294459, 'notification'), (295105, 'notification'),
    (298605, 'notification'), (298610, 'report'), (299591, 'notification'), (299612, 'notification'), (299619, 'notification'),
    (300134, 'notification'), (300244, 'notification'), (300266, 'notification'), (300321, 'notification'), (300601, 'notification'),
    (300798, 'notification'), (301575, 'notification'), (301980, 'notification'), (302308, 'notification'), (302805, 'notification'),
    (302837, 'decision'), (303415, 'decision'), (304070, 'report'), (304087, 'notification'), (304184, 'decision'),
    (304362, 'notification'), (304386, 'notification'), (304388, 'blocked'), (304506, 'report'), (304580, 'notification'),
    (304716, 'notification'), (304737, 'notification'), (305014, 'notification'), (305149, 'notification'), (305372, 'notification'),
    (305444, 'notification'), (306015, 'notification'), (306089, 'notification'), (306385, 'decision'), (306427, 'notification'),
    (306566, 'notification'), (306829, 'decision'), (306942, 'notification'), (306974, 'notification'), (307034, 'notification'),
]


def day(rng, scale=1):
    """[(second of the day, kind)], sorted. `scale` multiplies the messages."""
    kinds = KINDS * scale
    rng.shuffle(kinds)
    times = []
    while len(times) < len(kinds):
        start = rng.uniform(0, 86000)
        times += [start + rng.uniform(0, 300) for _ in range(rng.randint(1, 6))]
    return list(zip(sorted(times[: len(kinds)]), kinds))
