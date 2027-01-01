{
  Language.apply();
  const $ = (id) => document.getElementById(id),
    L = Language.pick;
  const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x));
  const part = (x, from, to) => clamp((x - from) / (to - from));
  const ease = (x) => (x < 0.5 ? 4 * x ** 3 : 1 - (2 - 2 * x) ** 3 / 2);
  const mix = (a, b, x) => a + (b - a) * x;
  const TOTAL = 4 * 3600 + 21 * 60;
  const time = (s) =>
    `${Math.floor(s / 3600)}:${String(Math.floor(s / 60) % 60).padStart(2, "0")}:${String(Math.floor(s) % 60).padStart(2, "0")}`;
  const random = (seed) => () => (seed = (seed * 16807) % 2147483647) / 2147483647; // the same on every visit
  const root = document.documentElement,
    calm = matchMedia("(prefers-reduced-motion: reduce)"),
    low = matchMedia("(max-height: 559px)");
  const moving = () => root.classList.contains("motion");
  // One of the 24 stills of the bay, by the moment in the recording (0 to 1).
  const frame = (at) => {
    const n = Math.min(23, Math.floor(at * 24));
    return `<i class="frame" style="--c:${n % 6};--r:${Math.floor(n / 6)}"></i>`;
  };

  /* ---- The Library ---- */

  const card = (title, line, length, picture) =>
    `<div class="card"><div class="thumb"><img src="assets/rec-${picture}.webp" alt="" width="640" height="360"><span${length ? "" : ` class="live"><i></i><b>${time(ago())}</b`}>${length ?? ""}</span></div><div><b>${title}</b><small>${line}</small></div></div>`;
  const opened = Date.now(),
    ago = () => 2537 + (Date.now() - opened) / 1000; // the third card is still recording
  const at3 = (en, de) => L(en, `${de} Uhr`),
    long = (h, m) => L(`${h}h ${m}m`, `${h} Std. ${m} Min.`),
    gb = (n) => L(`${n}`, `${n}`.replace(".", ","));
  Language.on(() => {
    $("today").innerHTML =
      card(
        L("Night sailing across the bay", "Nachts über die Bucht"),
        `harborlight, ${at3("3:00 a.m.", "3:00")}<br>1080p60, ${gb("6.6")} GB`,
        long(4, 21),
        "bay",
      ) +
      card(
        L("Rainy evening mix", "Musik für Regenabende"),
        `@SlowTapes, ${at3("midnight", "0:00")}<br>1080p60, ${gb("6.0")} GB`,
        long(5, 21),
        "rainy",
      ) +
      card(
        L("Building a synth, part 4", "Synthesizer bauen, Teil 4"),
        L("tinkerhaus, recording since 7:02 a.m.<br>1080p60", "tinkerhaus, läuft seit 7:02 Uhr<br>1080p60"),
        null,
        "radio",
      );
    $("yesterday").innerHTML =
      card(
        L("Boss rush, no hits", "Alle Bosse ohne Treffer"),
        `VexaPlays, ${at3("8:00 p.m.", "20:00")}<br>1080p60, ${gb("10.4")} GB`,
        long(2, 21),
        "boss",
      ) +
      card(
        L("Fishing until the legendary one bites", "Angeln, bis der Legendäre beißt"),
        `MossBeard, ${at3("1:00 a.m.", "1:00")}<br>1080p60, ${gb("9.9")} GB`,
        long(4, 21),
        "fishing",
      ) +
      card(
        L("Second evening, main stage", "Zweiter Abend, große Bühne"),
        `Open Air, ${at3("2:00 a.m.", "2:00")}<br>1080p60, ${gb("4.6")} GB`,
        long(2, 21),
        "stage",
      );
  });
  setInterval(() => {
    if (!document.hidden) document.querySelector(".live b").textContent = time(ago());
  }, 1000);

  /* ---- The opening: the night becomes a recording ---- */

  const opening = $("top"),
    stage = opening.querySelector(".stage"),
    hero = $("hero"),
    lead = opening.querySelector(".lead"),
    scene = $("scene"),
    target = () => document.querySelector(".today .thumb");
  const sea = new Bay(scene.firstElementChild),
    demo = new Bay($("picture").firstElementChild, { limit: 1.1e6 }),
    dawn = new Bay($("scene2").firstElementChild),
    night = new Bay($("night"), { sky: true, limit: 1e6 });
  const font = (s) => `600 ${s}px Geist, sans-serif`;
  document.fonts.load(font(100)).then(() => {
    sea.write("Tapedeck", font);
    risen = performance.now();
    wake();
  });
  let risen = Infinity;
  if (sea.gl) scene.style.background = "#0a1030";
  let size = {},
    soft = -1,
    pointer = [0, 0];
  function measure() {
    root.classList.toggle("motion", !calm.matches && !low.matches);
    const s = stage.getBoundingClientRect(),
      t = target().getBoundingClientRect();
    size = {
      W: s.width,
      H: innerHeight,
      x: t.left - s.left,
      y: t.top - s.top,
      w: t.width,
      h: t.height,
      run: opening.offsetHeight - innerHeight,
    };
    if (!moving()) {
      for (const e of [hero, lead, sea.canvas]) e.style.cssText = "";
      scene.style.clipPath = scene.style.opacity = "";
    }
    // upright windows: the text starts below the name, wherever that ends
    const narrow = clamp((1.3 - size.W / size.H) / 0.75),
      wide = Math.min(1.46, (size.W / Math.max((size.W * 9) / 16, size.H)) * 0.92);
    hero.style.setProperty("--under", `${Math.round(size.H * (1 - mix(0.475, 0.755, narrow) + wide * 0.085))}px`);
    dawn.pan = -0.42 * part(size.W, 700, 1200);
    soft = -1;
    chapters();
    draw();
    wake();
  }
  function open(p) {
    const { W, H } = size,
      out = part(p, 0.04, 0.24),
      k = ease(part(p, 0.26, 0.86));
    // a narrow window looks at the boat, with the moon hung lower
    const narrow = clamp((1.3 - W / H) / 0.75);
    sea.t = moving() ? part(p, 0, 0.8) : 0;
    const boat = mix(0.34, -0.13, sea.t),
      wide = W / Math.max((W * 9) / 16, H);
    sea.pan = narrow * (1 - k) * (boat + 0.06);
    sea.lift = narrow * (1 - k) * -0.135;
    // The name rises from behind the hills when the page opens and sets there again on the way down.
    // Where the window is narrow it hangs in the sky, above the text.
    const up = moving() ? 1 - (1 - part(performance.now(), risen, risen + 2200)) ** 4 : 1,
      sunk = part(p, 0.02, 0.27) ** 1.7;
    const low = (1 - up) * mix(0.46, 0.06, narrow) + sunk * mix(0.46, 0.1, narrow);
    sea.look = {
      word: [
        sea.pan,
        mix(0.475, 0.755, narrow) - low,
        Math.min(1.46, wide * 0.92),
        sea.written ? mix(1, up * (1 - part(p, 0.05, 0.2)), narrow) * (p < 0.28) : 0,
      ],
      aurora: (1 - part(sea.t, 0.2, 0.55)) * (moving() ? 0.25 + 0.75 * up : 1),
    };
    if (narrow && k < 1)
      Object.assign(sea.look, {
        moon: [mix(mix(0.63, 0.66, sea.t), sea.pan + 0.01, narrow * (1 - k)), mix(0.79, 0.92, sea.t)],
        boat: [boat, mix(0.245, 0.215, narrow * (1 - k)), mix(0.235, 0.155, narrow * (1 - k))],
      });
    // once it shrinks, the picture has to be as wide as the card's
    sea.w = k > 0 ? Math.max(W, (H * 16) / 9) : W;
    sea.h = k > 0 ? Math.max(H, (W * 9) / 16) : H;
    Object.assign(sea.canvas.style, {
      width: `${sea.w}px`,
      height: `${sea.h}px`,
      left: `${(W - sea.w) / 2}px`,
      top: `${(H - sea.h) / 2}px`,
    });
    if (!moving()) return;
    hero.style.opacity = 1 - out;
    hero.style.visibility = out === 1 ? "hidden" : "";
    hero.style.transform = `translateY(${-48 * out}px)`;
    lead.style.opacity = part(p, 0.66, 0.86);
    const x = size.x * k,
      top = size.y * k,
      w = mix(W, size.w, k),
      h = mix(H, size.h, k),
      r = k < 0.9 ? 28 * part(k, 0, 0.2) : mix(28, 12, part(k, 0.9, 1)),
      foot = k < 0.9 ? r : mix(28, 0, part(k, 0.9, 1));
    scene.style.clipPath = `inset(${top}px ${W - x - w}px ${H - top - h}px ${x}px round ${r}px ${r}px ${foot}px ${foot}px)`;
    const scale = Math.max(w / 1600, h / 900) / Math.max(W / 1600, H / 900);
    sea.canvas.style.transform = `translate(${x + w / 2 - W / 2}px,${top + h / 2 - H / 2}px) scale(${scale})`;
    scene.style.opacity = 1 - part(p, 0.88, 0.94); // from here on the card shows its own picture
  }

  /* ---- One loop draws the scenes, and only those that can be seen ---- */

  const seen = new Map();
  const eyes = new IntersectionObserver(
    (list) => {
      for (const e of list) seen.set(e.target, e.isIntersecting);
      wake();
    },
    { rootMargin: "160px 0px" },
  );
  for (const e of [opening, $("picture"), $("scene2")]) eyes.observe(e);
  const glow = $("glow").getContext("2d");
  let loop = 0,
    before = 0,
    once = true,
    painted = 0;
  // The sky behind the whole page: night at the top, first light at the end. It stays dark enough for white text.
  const SKIES = [
    [0, "#050a20", "#0b1644", "#1b2d6b", 0.5, 1],
    [0.35, "#090d30", "#1a1b58", "#372a78", 0.38, 0.9],
    [0.68, "#130f3a", "#2f2063", "#5f3179", 0.1, 0.6],
    [1, "#1f1b50", "#4c2b6e", "#82416b", 0, 0.25],
  ].map(([a, t, m, l, aurora, starry]) => [a, Bay.rgb(t), Bay.rgb(m), Bay.rgb(l), aurora, starry]);
  function paint(now) {
    const y = clamp(scrollY / end),
      i = Math.max(
        1,
        SKIES.findIndex((s) => s[0] >= y),
      ),
      a = SKIES[i - 1],
      b = SKIES[i],
      k = part(y, a[0], b[0]),
      c = (n) => a[n].map((v, j) => mix(v, b[n][j], k));
    night.look = { top: c(1), mid: c(2), low: c(3), aurora: mix(a[4], b[4], k), starry: mix(a[5], b[5], k), cloudy: 0, moony: 0, sunny: 0 };
    night.par = [0, 0];
    night.fit(innerWidth, innerHeight);
    night.draw(now);
  }
  function wake() {
    once = true;
    if (!loop) {
      before = 0;
      loop = requestAnimationFrame(tick);
    }
  }
  function tick(now) {
    loop = 0;
    const ms = before ? now - before : 16,
      want = moving() ? clamp(scrollY / size.run) : 0;
    before = now;
    const near = seen.get(opening) && !document.hidden;
    if (near || once) {
      // follows the wheel smoothly instead of jumping with each notch
      soft = soft < 0 || Math.abs(want - soft) < 0.0004 ? want : soft + (want - soft) * (1 - Math.exp(-ms / 85));
      sea.par = sea.par.map((v, i) => v + (pointer[i] - v) * 0.05);
      open(soft);
    }
    let busy = false;
    // the sun comes up with the last stretch of the page
    const rise = moving() ? 0.52 + 0.48 * part(scrollY, starts.at(-1) - innerHeight * 0.7, end - 2) : 1;
    dawn.t = once && !seen.get($("scene2")) ? rise : dawn.t + (rise - dawn.t) * (moving() ? 1 - Math.exp(-ms / 140) : 1);
    const live = [
      [sea, near && soft < 0.94],
      [demo, seen.get($("picture"))],
      [dawn, seen.get($("scene2"))],
    ];
    for (const [b, on] of live) {
      if (!on || !b.gl) continue;
      busy = true;
      if (moving() && ms < 120) b.pace(ms);
      b.fit(b.w ?? b.canvas.clientWidth, b.h ?? b.canvas.clientHeight);
      b.draw(moving() ? now / 1000 : 0);
      if (b === demo) glow.drawImage(b.canvas, 0, 0, 32, 18);
    }
    // slow light needs no more than 20 pictures a second
    const behind = night.gl && !document.hidden && (!moving() || soft > 0.2);
    if (behind && (once || now - painted > 48)) {
      painted = now;
      if (moving() && ms < 120 && !busy) night.pace(ms);
      paint(moving() ? now / 1000 : 0);
    }
    once = false;
    if (moving() && (behind || busy || (near && soft !== want))) loop = requestAnimationFrame(tick);
  }
  // the water answers the pointer
  for (const [e, b] of [
    [hero, sea],
    [$("install"), dawn],
  ]) {
    e.addEventListener("pointermove", (x) => moving() && b.touch(x.clientX, x.clientY), { passive: true });
    e.addEventListener("pointerdown", (x) => moving() && b.touch(x.clientX, x.clientY, true), { passive: true });
    for (const kind of ["pointerleave", "pointercancel"]) e.addEventListener(kind, () => b.let());
    e.addEventListener("pointerup", (x) => x.pointerType !== "mouse" && b.let());
  }
  if (matchMedia("(hover: hover)").matches)
    hero.addEventListener("pointermove", (e) => (pointer = [(e.clientX / innerWidth - 0.5) * 0.022, 0]));

  /* ---- The page's seek bar: drag it, or go from chapter to chapter ---- */

  const marks = [...document.querySelectorAll("[data-chapter]")],
    track = $("track"),
    list = $("list"),
    tip = $("tip"),
    bar = document.querySelector(".bar");
  const KAPITEL = {
    top: "Start",
    library: "Mediathek",
    watch: "Player",
    search: "Suche",
    recording: "Aufnahme",
    services: "Auswahl",
    hosting: "Hosting",
    install: "Installation",
  };
  const label = (m) => L(m.dataset.chapter, KAPITEL[m.id]);
  track.innerHTML = marks.map((m) => `<a href="#${m.id}" draggable="false"><span><i></i></span><b></b></a>`).join("");
  list.innerHTML = marks.map((m) => `<a href="#${m.id}"><span></span><time></time></a>`).join("");
  Language.on(() =>
    marks.forEach((m, i) => {
      track.children[i].lastChild.textContent = list.children[i].firstChild.textContent = label(m);
    }),
  );
  let starts = [],
    end = 1,
    current = -1;
  function chapters() {
    end = Math.max(1, root.scrollHeight - innerHeight);
    starts = marks.map((m, i) => (i ? Math.min(end, m.getBoundingClientRect().top + scrollY) : 0));
    [...track.children].forEach(
      (a, i) => (a.style.flex = `${Math.max(0.03, ((starts[i + 1] ?? end + innerHeight * 0.6) - starts[i]) / end)} 1 0`),
    );
    [...list.children].forEach((a, i) => (a.lastChild.textContent = time((starts[i] / end) * TOTAL)));
  }
  const until = (i) => starts[i + 1] ?? end;
  function draw() {
    const y = clamp(scrollY, 0, end),
      now =
        y >= end - 2
          ? marks.length - 1
          : Math.max(
              0,
              starts.findLastIndex((s) => s <= y + 8),
            );
    $("clock").textContent = time((y / end) * TOTAL);
    [...track.children].forEach(
      (a, i) =>
        (a.firstChild.firstChild.style.transform = `scaleX(${y >= end - 2 ? 1 : part(y, starts[i], Math.max(starts[i] + 1, until(i)))})`),
    );
    $("state").classList.toggle("saved", !moving() ? y > innerHeight * 0.6 : y > size.run * 0.86);
    if (now === current) return;
    current = now;
    $("name").textContent = label(marks[now]);
    for (const l of [track, list])
      [...l.children].forEach((a, i) => (i === now ? a.setAttribute("aria-current", "true") : a.removeAttribute("aria-current")));
  }
  let glide = 0;
  const halt = () => {
    cancelAnimationFrame(glide);
    glide = 0;
  };
  function go(to, then) {
    halt();
    if (calm.matches) {
      scrollTo(0, to);
      then?.();
      return;
    }
    const from = scrollY,
      way = to - from,
      lasts = clamp(Math.abs(way) * 0.45, 450, 1300),
      start = performance.now();
    const step = (now) => {
      const x = part(now, start, start + lasts);
      scrollTo(0, from + way * ease(x));
      if (x < 1) glide = requestAnimationFrame(step);
      else {
        glide = 0;
        then?.();
      }
    };
    glide = requestAnimationFrame(step);
  }
  const reach = (i) =>
    go(i === marks.length - 1 ? end : starts[i], () => marks[i].id !== "top" && history.replaceState(null, "", "#" + marks[i].id));
  $("next").onclick = () => {
    const y = scrollY,
      i = starts.findIndex((s) => s > y + 8 && s < end - 1);
    if (y >= end - 2) go(0);
    else if (i < 0) go(end);
    else reach(i);
  };
  document.addEventListener("click", (e) => {
    const a = e.target.closest('a[href^="#"]'),
      i = a ? marks.findIndex((m) => "#" + m.id === a.getAttribute("href")) : -1;
    if (i < 0 || e.ctrlKey || e.metaKey || e.shiftKey || a.classList.contains("skip")) return;
    e.preventDefault();
    list.hidePopover?.();
    if (!a.closest("#track") || e.detail === 0) reach(i);
  });
  for (const e of ["wheel", "touchstart"])
    addEventListener(
      e,
      (x) => {
        if (!x.target.closest?.(".bar")) halt();
      },
      { passive: true },
    );

  // where on the page a place on the track is
  function place(x) {
    const all = [...track.children].map((a) => a.getBoundingClientRect()),
      i = Math.max(
        0,
        all.findLastIndex((r) => r.left <= x),
      ),
      r = all[i];
    return { i, y: mix(starts[i], until(i), part(x, r.left, r.right)) };
  }
  let drag = null;
  function hint(x) {
    const { i, y } = place(x),
      b = bar.getBoundingClientRect();
    tip.innerHTML = `${frame(y / end)}<p>${label(marks[i])}<time>${time((y / end) * TOTAL)}</time></p>`;
    tip.style.transform = `translateX(${clamp(x - b.left - tip.offsetWidth / 2, 0, b.width - tip.offsetWidth)}px)`;
    tip.classList.add("on");
    [...track.children].forEach((a, n) => a.classList.toggle("over", n === i));
  }
  const unhint = () => {
    tip.classList.remove("on");
    [...track.children].forEach((a) => a.classList.remove("over"));
  };
  track.addEventListener("pointerdown", (e) => {
    if (e.button) return;
    halt();
    track.setPointerCapture(e.pointerId);
    drag = { from: e.clientX, x: e.clientX, moved: false };
    hint(e.clientX);
  });
  track.addEventListener("pointermove", (e) => {
    hint(e.clientX);
    if (!drag) return;
    drag.x = e.clientX;
    if (!drag.moved && Math.abs(drag.x - drag.from) > 4) {
      drag.moved = true;
      const follow = () => {
        if (!drag) return;
        const d = place(drag.x).y - scrollY;
        if (Math.abs(d) > 1) scrollTo(0, scrollY + (calm.matches ? d : Math.sign(d) * Math.max(1, Math.abs(d) * 0.2)));
        requestAnimationFrame(follow);
      };
      follow();
    }
  });
  track.addEventListener("pointerup", (e) => {
    const d = drag;
    drag = null;
    if (d && !d.moved) reach(place(e.clientX).i);
    else if (d) go(place(e.clientX).y);
    if (e.pointerType !== "mouse") unhint();
  });
  track.addEventListener("pointercancel", () => {
    drag = null;
    unhint();
  });
  track.addEventListener("pointerleave", () => drag || unhint());
  track.addEventListener("focusin", (e) => {
    const a = e.target.closest("a");
    if (a?.matches(":focus-visible")) {
      const r = a.getBoundingClientRect();
      hint(r.left + 1);
    }
  });
  track.addEventListener("focusout", unhint);

  addEventListener(
    "scroll",
    () => {
      draw();
      if (!loop) wake();
    },
    { passive: true },
  );
  new ResizeObserver(measure).observe(document.body);
  addEventListener("resize", measure);
  calm.addEventListener("change", measure);

  /* ---- The demo recording ---- */

  const LINES = [
    `9 tidewalker yo
14 mossy_ first
95 pixelmoth never caught this live before, hi
210 oakley_ it’s 1pm here lol, morning
460 northwind is that fog or is my monitor dying
720 juniper coffee ready harborCoffee
735 mossy_ harborCoffee harborCoffee
1180 sable what boat is this
1204 oakley_ type !boat
1890 oakley_ here we go harborBoat
1902 tidewalker harborBoat harborBoat harborBoat
1950 tidewalker the water sounds so good with headphones
2110 pixelmoth how much wind
2400 northwind 12 knots
2950 juniper omg the lighthouse
3030 sable does anyone still live in the lighthouse?
3120 oakley_ no, automated since the 80s
3800 tidewalker falling asleep gn harborSleep
3815 mossy_ gn tide harborSleep
4400 pixelmoth ????
4404 mossy_ WHAT WAS THAT
4422 northwind dolphin
4424 juniper DOLPHIN harborDolphin harborDolphin
4426 mossy_ harborDolphin harborDolphin harborDolphin
4433 sable THERE’S TWO OF THEM
4441 oakley_ clip it
4444 mossy_ CLIP IT
4450 pixelmoth harborDolphin harborDolphin
4475 northwind ok I’m glad I stayed up
5300 northwind moon finally came out
6200 juniper coffee nr 2 harborCoffee
6900 sable lighthouse is so tiny now
7180 oakley_ that’s about half way
7290 mossy_ chat is asleep harborSleep
7900 pixelmoth wind is turning?
8350 northwind jib is flapping a bit
9100 juniper still here harborCoffee
10050 sable wait it’s getting light
10900 oakley_ here it comes
11050 pixelmoth sunrise!!
11056 mossy_ SUNRISE
11064 tidewalker woke up just in time for the sunrise
11079 northwind screenshotted
11090 juniper ok that was worth it harborBoat
11110 sable no way that’s real
11900 oakley_ questions now, use !ask
12300 pixelmoth how long did it take you to learn
12950 tidewalker what do you even eat out there
13600 juniper coffee probably harborCoffee
14500 northwind land
15200 sable thx for the stream
15560 mossy_ gn or gm idk harborSleep`,
    `9 tidewalker moin
14 mossy_ erster
95 pixelmoth endlich mal live dabei, hi
210 oakley_ hier ist es 13 uhr lol, guten morgen
460 northwind ist das nebel oder geht mein monitor kaputt
720 juniper kaffee ist fertig harborCoffee
735 mossy_ harborCoffee harborCoffee
1180 sable was ist das für ein boot
1204 oakley_ schreib mal !boot
1890 oakley_ los gehts harborBoat
1902 tidewalker harborBoat harborBoat harborBoat
1950 tidewalker das wasser klingt so gut mit kopfhörern
2110 pixelmoth wie viel wind ist
2400 northwind 12 knoten
2950 juniper omg der leuchtturm
3030 sable wohnt da noch wer im leuchtturm?
3120 oakley_ nee, läuft seit den 80ern automatisch
3800 tidewalker schlaf gleich ein gn harborSleep
3815 mossy_ gn tide harborSleep
4400 pixelmoth ????
4404 mossy_ WAS WAR DAS
4422 northwind delfin
4424 juniper DELFIN harborDolphin harborDolphin
4426 mossy_ harborDolphin harborDolphin harborDolphin
4433 sable DA SIND ZWEI
4441 oakley_ clip das
4444 mossy_ CLIP
4450 pixelmoth harborDolphin harborDolphin
4475 northwind ok gut dass ich wach geblieben bin
5300 northwind da ist ja der mond
6200 juniper kaffee nr 2 harborCoffee
6900 sable leuchtturm ist schon so klein
7180 oakley_ das war ca die hälfte
7290 mossy_ der chat schläft harborSleep
7900 pixelmoth wind dreht oder?
8350 northwind das vorsegel flattert bisschen
9100 juniper immer noch da harborCoffee
10050 sable warte es wird hell
10900 oakley_ jetzt kommts
11050 pixelmoth sonnenaufgang!!
11056 mossy_ SONNENAUFGANG
11064 tidewalker pünktlich zum sonnenaufgang aufgewacht
11079 northwind screenshot gemacht
11090 juniper ok das hat sich gelohnt harborBoat
11110 sable das ist doch nicht echt
11900 oakley_ jetzt fragen, mit !frage
12300 pixelmoth wie lange hast du gebraucht um das zu lernen
12950 tidewalker was isst du da draußen eigentlich
13600 juniper kaffee wahrscheinlich harborCoffee
14500 northwind land
15200 sable danke für den stream
15560 mossy_ gn oder gm keine ahnung harborSleep`,
  ].map((x) =>
    x.split("\n").map((l) => {
      const [, t, who, text] = l.match(/^(\d+) (\S+) (.+)$/);
      return { t: +t, who, text, kind: "chat" };
    }),
  );
  const FOUND = [
    {
      t: 2405,
      kind: "words",
      text: [
        "We’ve got about twelve knots of wind, so this is going to take all night",
        "Wir haben ungefähr zwölf Knoten Wind, das dauert also die ganze Nacht",
      ],
    },
    { t: 2940, kind: "words", text: ["That’s the old lighthouse there on the right", "Da rechts, das ist der alte Leuchtturm"] },
    { t: 4425, kind: "clip", text: ["Two dolphins next to the boat", "Zwei Delfine neben dem Boot"] },
    {
      t: 4436,
      kind: "words",
      text: ["Oh, hello. That’s a dolphin. That’s a dolphin right there", "Oh, hallo. Ein Delfin. Da ist ein Delfin"],
    },
    { t: 6180, kind: "words", text: ["Getting another coffee, back in a second", "Ich hol mir noch einen Kaffee, bin gleich wieder da"] },
    { t: 11040, kind: "bookmark", text: ["sunrise, use for thumbnail", "Sonnenaufgang, fürs Vorschaubild nehmen"] },
  ];
  // Emotes are words in the chat and pictures on the page.
  const EMOTE = { harborDolphin: "dolphin", harborCoffee: "coffee", harborSleep: "sleep", harborBoat: "boat" };
  const plain = (text) => text.replace(/ ?harbor[A-Z]\w+/g, "");
  function write(into, text, word) {
    for (const bit of text.split(/(harbor[A-Z]\w+)/)) {
      if (EMOTE[bit]) {
        into.insertAdjacentHTML("beforeend", `<svg class="e" role="img" aria-label="${bit}"><use href="#e-${EMOTE[bit]}"/></svg>`);
        continue;
      }
      const i = word ? bit.toLowerCase().indexOf(word) : -1;
      if (i < 0) {
        into.append(bit);
        continue;
      }
      const mark = document.createElement("mark");
      mark.textContent = bit.slice(i, i + word.length);
      into.append(bit.slice(0, i), mark, bit.slice(i + word.length));
      word = "";
    }
  }
  const KIND = {
    chat: ["Chat", "Chat"],
    words: ["Transcript", "Transkript"],
    clip: ["Clip", "Clip"],
    bookmark: ["Bookmark", "Lesezeichen"],
  };
  let SAID, OTHER;
  const HUES = {
    tidewalker: "#d6c53a",
    pixelmoth: "#4cc9e8",
    oakley_: "#c08bff",
    northwind: "#ff9d5c",
    juniper: "#ff8fb1",
    sable: "#55cf9d",
    mossy_: "#9fdc5c",
  };
  const BADGE = { oakley_: ["M", "#0a8a45"], juniper: ["6", "#7c3aed"], northwind: ["12", "#5b3fd6"], mossy_: ["3", "#7c3aed"] };
  const HOT = [
    [720, "Coffee, then casting off", "Kaffee, dann Leinen los"],
    [4430, "Two dolphins", "Zwei Delfine"],
    [11060, "Sunrise", "Sonnenaufgang"],
  ];
  const busy = Array.from({ length: 120 }, (_, i) => {
    const t = ((i + 0.5) / 120) * TOTAL;
    return { r: 0, t, hot: HOT.some(([h]) => Math.abs(h - t) < 190) };
  });
  {
    const r = random(5);
    $("busy").innerHTML = busy
      .map((b) => `<i class="${b.hot ? "hot" : ""}" style="height:${Math.round(b.hot ? 62 + r() * 38 : 8 + r() * 20)}%"></i>`)
      .join("");
  }

  const player = document.querySelector(".player"),
    seek = $("seek"),
    chat = $("chat");
  let at = 6900,
    shown = -1,
    run = 0;
  function showChat(smooth) {
    const upto = SAID.findLastIndex((m) => m.t <= at);
    if (upto === shown) return;
    const fresh = smooth && upto === shown + 1;
    shown = upto;
    chat.replaceChildren(
      ...SAID.slice(Math.max(0, upto - 17), upto + 1).map((m, i, a) => {
        const li = document.createElement("li"),
          t = document.createElement("time"),
          p = document.createElement("span"),
          b = document.createElement("b");
        t.textContent = time(m.t);
        b.textContent = m.who;
        b.style.color = HUES[m.who];
        if (BADGE[m.who]) {
          const g = document.createElement("i");
          [g.textContent, g.style.background] = BADGE[m.who];
          g.className = "bd";
          p.append(g);
        }
        p.append(b, ": ");
        write(p, m.text);
        li.append(t, p);
        if (fresh && i === a.length - 1) li.className = "new";
        return li;
      }),
    );
  }
  function show(t, smooth) {
    at = clamp(t, 0, TOTAL);
    seek.value = at;
    seek.setAttribute("aria-valuetext", time(at));
    $("now").textContent = time(at);
    $("played").style.transform = `scaleX(${at / TOTAL})`;
    $("chapter").textContent = at < 1880 ? "Just Chatting" : at < 11400 ? L("Sailing", "Segeln") : L("Questions", "Fragen");
    demo.t = at / TOTAL;
    if (!moving()) wake();
    showChat(smooth);
  }
  const icon = (button, playing) => button.querySelector("use").setAttribute("href", playing ? "#i-pause" : "#i-play");
  function pause() {
    cancelAnimationFrame(run);
    run = 0;
    player.classList.remove("playing");
    icon($("play"), false);
    $("play").setAttribute("aria-label", L("Play", "Abspielen"));
  }
  function play() {
    if (run) return pause();
    if (at >= TOTAL) show(0);
    let before = performance.now();
    const step = (now) => {
      show(at + (now - before) * 0.12, true);
      before = now;
      if (at >= TOTAL) return pause();
      run = requestAnimationFrame(step);
    };
    run = requestAnimationFrame(step);
    player.classList.add("playing");
    icon($("play"), true);
    $("play").setAttribute("aria-label", "Pause");
  }
  $("play").onclick = $("big").onclick = play;
  $("picture").onclick = play;
  seek.oninput = () => show(+seek.value);
  const peek = $("peek");
  seek.addEventListener("pointermove", (e) => {
    const r = seek.parentElement.getBoundingClientRect(),
      x = part(e.clientX, r.left, r.right);
    peek.innerHTML = `${frame(x)}<span>${time(x * TOTAL)}</span>`;
    peek.style.transform = `translateX(${clamp(x * r.width, 88, r.width - 88)}px)`;
    peek.classList.add("on");
  });
  seek.addEventListener("pointerleave", () => peek.classList.remove("on"));
  $("highlights").onclick = (e) => {
    const b = e.target.closest("button");
    if (b) show(+b.dataset.at);
  };
  new IntersectionObserver(([e]) => {
    if (!e.isIntersecting && run) pause();
  }).observe(player);
  seek.addEventListener("keydown", (e) => {
    if (e.key === " " || e.key === "k") {
      e.preventDefault();
      play();
    }
  });
  Language.on(() => {
    const n = L(0, 1);
    SAID = LINES[n];
    OTHER = FOUND.map((m) => ({ ...m, text: m.text[n] }));
    shown = -1;
    $("highlights").innerHTML = HOT.map(
      ([t, ...text]) => `<li><button data-at="${t}"><time>${time(t)}</time>${text[n]}</button></li>`,
    ).join("");
    show(at);
    if (!run) pause();
  });

  /* ---- Search ---- */

  const q = $("q"),
    results = $("results"),
    BARS = 160;
  {
    const r = random(9),
      wave = Array.from({ length: BARS }, (_, i) => {
        const t = ((i + 0.5) / BARS) * TOTAL,
          near = Math.max(...HOT.map(([h]) => Math.exp(-(((t - h) / 260) ** 2))));
        return 0.06 + 0.16 * r() + near * (0.5 + 0.26 * r());
      });
    $("wave").innerHTML = wave.map((y) => `<i style="--y:${y.toFixed(3)}"></i>`).join("");
  }
  function find() {
    const word = q.value.trim().toLowerCase(),
      has = (m) => plain(m.text).toLowerCase().includes(word),
      all = word ? [...OTHER, ...SAID].filter(has) : [];
    const hits = all.slice(0, 4).sort((a, b) => a.t - b.t),
      at = new Set(
        all.flatMap((m) => {
          const i = Math.min(BARS - 1, Math.floor((m.t / TOTAL) * BARS));
          return [i, i - (i % 2)];
        }),
      );
    [...$("wave").children].forEach((e, i) => e.classList.toggle("hit", at.has(i)));
    results.replaceChildren(
      ...hits.map((m, n) => {
        const li = document.createElement("li"),
          b = document.createElement("button"),
          small = document.createElement("small");
        li.style.setProperty("--n", n);
        b.innerHTML = `<span class="shot">${frame(m.t / TOTAL)}<time>${time(m.t)}</time></span><span class="say2"></span>`;
        small.textContent = L(...KIND[m.kind]) + (m.who ? `, ${m.who}` : "");
        b.lastChild.append(small);
        write(b.lastChild, m.text, word);
        b.onclick = () => {
          show(m.t);
          const r = player.getBoundingClientRect();
          go(r.top + scrollY - Math.max(16, (innerHeight - 92 - r.height) / 2), () => seek.focus({ preventScroll: true }));
        };
        li.append(b);
        return li;
      }),
    );
    if (!hits.length) {
      const p = document.createElement("li");
      p.className = "none";
      p.textContent = word
        ? L(
            `Nothing found for “${q.value.trim()}”. This demo has only one recording.`,
            `Nichts gefunden für „${q.value.trim()}“. In der Demo gibt es nur eine Aufnahme.`,
          )
        : L("Type a word from the chat, like coffee.", "Gib ein Wort aus dem Chat ein, zum Beispiel Kaffee.");
      results.append(p);
    }
  }
  q.oninput = find;
  // a word that stands in the field moves to the other language with the page
  const WORDS = [
    ["coffee", "kaffee"],
    ["dolphin", "delfin"],
    ["lighthouse", "leuchtturm"],
    ["sunrise", "sonnenaufgang"],
  ];
  Language.on(() => {
    const w = WORDS.find((w) => w.includes(q.value.trim().toLowerCase()));
    if (w) q.value = L(...w);
    find();
  });
  document.querySelector(".try").onclick = (e) => {
    if (e.target.tagName === "BUTTON") {
      q.value = e.target.textContent;
      find();
    }
  };
  addEventListener("keydown", (e) => {
    const r = q.getBoundingClientRect();
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k" && r.top > 0 && r.bottom < innerHeight) {
      e.preventDefault();
      q.focus();
      q.select();
    }
  });

  /* ---- The film strip ---- */

  const film = $("film"),
    says = $("status"),
    FROM = ["From the VOD", "Aus dem VOD"];
  film.innerHTML = Array.from(
    { length: 10 },
    (_, i) => `<div class="on"><p></p><div class="cell"><i style="--i:${i}"></i></div></div>`,
  ).join("");
  const cells = [...film.children],
    wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const tell = (e, text) => {
    e.said = text;
    e.textContent = L(...text);
  }; // remembers both languages
  const state = (kind, ...text) => {
    says.className = kind;
    tell(says.lastChild, text);
  };
  const lose = (c, ...why) => {
    c.className = "lost";
    tell(c.firstChild, why);
  };
  const fill = (c) => {
    c.className = "lost filled";
    tell(c.firstChild, FROM);
  };
  Language.on(() => {
    for (const e of [says.lastChild, ...cells.map((c) => c.firstChild)]) if (e.said) e.textContent = e.textContent && L(...e.said);
  });
  let take = 0;
  // Records the ten frames and loses `down` on the way. Starts at `from`, where everything before is already saved.
  async function record(from, down) {
    const mine = ++take,
      gone = () => mine !== take;
    cells.forEach((c, i) => {
      c.className = i < from && i ? "on" : "";
      c.firstChild.textContent = "";
    });
    if (from) fill(cells[0]);
    else lose(cells[0], "Started 14 min late", "14 Min. zu spät");
    for (let i = from || 1; i < 10; i++) {
      const c = cells[i];
      if (!c.offsetWidth) {
        c.className = "on";
        continue;
      }
      if (i === down) {
        lose(c, "Server down", "Server aus");
        state("down", "Server is down", "Der Server ist aus");
        await wait(1500);
        if (gone()) return;
        tell(c.firstChild, ["Server restarted", "Neu gestartet"]);
        continue;
      }
      state("rec", "Recording", "Nimmt auf");
      c.className = "on head";
      await wait(430);
      if (gone()) return;
      c.className = "on";
    }
    state("down", "Stream is over, getting the missing parts", "Stream ist vorbei, die Lücken werden geholt");
    await wait(1100);
    if (gone()) return;
    for (const c of cells.filter((c) => c.className === "lost")) {
      fill(c);
      await wait(450);
      if (gone()) return;
    }
    state("", ...DONE);
  }
  const DONE = ["Saved, nothing missing", "Gespeichert, es fehlt nichts"];
  fill(cells[0]);
  fill(cells[5]);
  state("", ...DONE);
  $("crash").onclick = () => {
    const open = cells.map((c, i) => i).filter((i) => i > 2 && i < 8 && cells[i].offsetWidth && cells[i].firstChild.textContent === ""),
      at = open[Math.floor(Math.random() * open.length)] ?? 5;
    says.setAttribute("aria-live", "polite");
    if (moving()) return record(at, at);
    cells.forEach((c, i) => {
      c.className = "on";
      c.firstChild.textContent = "";
      if (!i || i === at) fill(c);
    });
  };
  // what waits until it is seen, then comes once
  function when(e, share, act) {
    const o = new IntersectionObserver(
      ([x]) => {
        if (x.isIntersecting) {
          act();
          o.disconnect();
        }
      },
      { threshold: share, rootMargin: "0px 0px -80px" },
    );
    o.observe(e);
  }
  when(film, 0.8, () => moving() && !take && record(0, 5));
  $("phone").classList.add("wait");
  when($("phone"), 0.4, () => $("phone").classList.remove("wait"));

  /* ---- The month ---- */

  const TODAY = 13,
    STREAMS = [0, 2, 5],
    PICS = ["bay", "fishing", "radio", "stage", "boss", "rainy"]; // Monday, Wednesday, Saturday
  const WEEK = [
      ["Mon", "Mo"],
      ["Tue", "Di"],
      ["Wed", "Mi"],
      ["Thu", "Do"],
      ["Fri", "Fr"],
      ["Sat", "Sa"],
      ["Sun", "So"],
    ],
    picked = new Set([2]);
  const weekday = (d) => (d + 3) % 7; // January 1, 2027 is a Friday
  $("month").innerHTML =
    WEEK.map(() => `<li class="head"></li>`).join("") +
    "<li></li>".repeat(weekday(1)) +
    Array.from({ length: 31 }, (_, i) => {
      const d = i + 1,
        live = STREAMS.includes(weekday(d));
      return `<li class="day${live ? " live" : ""}${d < TODAY ? " past" : ""}${d === TODAY ? " today" : ""}" data-d="${d}"><i style="background-image:url(assets/rec-${PICS[(i * 5) % 6]}.webp)"></i><span>${d}</span></li>`;
    }).join("");
  $("days").innerHTML = WEEK.map((w, i) => `<button type="button" data-w="${i}" aria-pressed="${picked.has(i)}"></button>`).join("");
  function plan() {
    const which = document.querySelector("#which :checked").value,
      ahead = [...document.querySelectorAll("#month .live:not(.past)")];
    const takes = ahead.filter((e, i) =>
      which === "this" ? i === 0 : which === "next" ? i === 1 : which === "every" || picked.has(weekday(+e.dataset.d)),
    );
    document.querySelectorAll("#month .day").forEach((e) => {
      const n = takes.indexOf(e);
      e.classList.toggle("rec", n >= 0);
      e.querySelector("i").style.setProperty("--n", Math.max(0, n));
    });
    $("days").classList.toggle("off", which !== "planned");
    $("count").textContent =
      takes.length === 1
        ? L("1 stream gets recorded", "1 Stream wird aufgenommen")
        : takes.length
          ? L(`${takes.length} streams get recorded`, `${takes.length} Streams werden aufgenommen`)
          : L("No stream on these days", "An diesen Tagen kein Stream");
  }
  $("which").onchange = plan;
  $("days").onclick = (e) => {
    const b = e.target.closest("button");
    if (!b) return;
    const w = +b.dataset.w;
    picked.has(w) ? picked.delete(w) : picked.add(w);
    b.setAttribute("aria-pressed", picked.has(w));
    plan();
  };
  Language.on(() => {
    WEEK.forEach((w, i) => {
      $("month").children[i].textContent = $("days").children[i].textContent = L(...w);
    });
    plan();
  });

  $("copy").onclick = async () => {
    let text = L("Copied", "Kopiert");
    try {
      await navigator.clipboard.writeText($("cmd").textContent);
    } catch {
      getSelection().selectAllChildren($("cmd"));
      text = L("Selected", "Markiert");
    }
    $("copy").textContent = text;
    setTimeout(() => ($("copy").textContent = L("Copy", "Kopieren")), 1800);
  };
  for (const b of document.querySelectorAll(".lang"))
    b.onclick = () => {
      const change = () => {
        Language.set(L("de", "en"));
        current = -1;
        measure();
      };
      document.startViewTransition && moving() ? document.startViewTransition(change) : change();
    };
  current = -1;
  measure();
  document.fonts?.ready.then(measure);
}
