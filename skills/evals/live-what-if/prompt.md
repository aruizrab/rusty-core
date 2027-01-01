---
tags: [skill-creator]
max_turns: 80
timeout_seconds: 900
allowed_tools: [Read, Glob, Grep, Skill, Write, Edit, Bash]
---

Start a live Rusty Core network with 40 smart meters on two gNBs, and leave it running so that we can play with it. When it has settled at 20 seconds, cut one gNB off from the core for 10 seconds, and at the same time let 5 new phones try to join there. I also want to see what would have happened from exactly that moment if we had not cut it off, with the same 5 phones. Follow both until 60 seconds. Which phones got on the network and when, in both cases? What did the core notice? Keep a recording of both, and clean up behind you.
