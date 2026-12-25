// The small copy of wingspan at the top of the page, and the clips below it.
const still = matchMedia('(prefers-reduced-motion: reduce)');

const screen = document.querySelector('.screen');
const bar = document.querySelector('.spaces');
const said = document.querySelector('.said');
const windows = [...screen.querySelectorAll('.window')];

// The windows that are full screen, left to right, and the space that shows: 0 is the desktop.
let full = [];
let shown = 0;

function draw() {
  screen.style.setProperty('--shown', shown);
  screen.classList.toggle('covered', shown > 0);
  for (const w of windows) {
    const space = full.indexOf(w) + 1;
    w.classList.toggle('full', space > 0);
    w.style.setProperty('--space', space);
    w.inert = space !== shown;
    const verb = space ? 'Put back' : 'Maximize';
    w.querySelector('button').ariaLabel = `${verb} ${w.dataset.window}`;
  }
  const names = ['Desktop', ...full.map((w) => w.dataset.window)];
  bar.replaceChildren(
    ...names.map((name, i) => {
      const b = document.createElement('button');
      b.type = 'button';
      b.textContent = name;
      b.ariaPressed = String(i === shown);
      b.onclick = () => go(i);
      return b;
    }),
  );
}

function go(space) {
  shown = space;
  draw();
  bar.children[space].focus();
}

for (const w of windows) {
  w.querySelector('button').onclick = () => {
    const name = w.dataset.window;
    screen.classList.add('tried'); // the cue on the green button has done its job
    if (full.includes(w)) {
      full = full.filter((f) => f !== w);
      shown = 0;
      said.textContent = `${name} is back on the desktop.`;
    } else {
      // Right of the space that shows, as wingspan does it.
      full.splice(shown, 0, w);
      shown += 1;
      said.textContent = `${name} is full screen on its own space.`;
    }
    draw();
  };
}

document.querySelector('.still').hidden = true;
screen.hidden = bar.hidden = false;
draw();

// Clips play while they are on screen. With reduced motion they wait for a click.
const seen = new IntersectionObserver(
  (entries) => {
    for (const { target, isIntersecting } of entries) {
      if (!isIntersecting) target.pause();
      else if (!still.matches && !target.dataset.stopped) target.play().catch(() => {});
    }
  },
  { threshold: 0.4 },
);
for (const video of document.querySelectorAll('video')) {
  const b = document.createElement('button');
  const name = video.closest('article').querySelector('h3').textContent;
  const label = () => {
    b.textContent = video.paused ? 'Play' : 'Pause';
    b.ariaLabel = `${b.textContent} the clip: ${name}`;
  };
  b.type = 'button';
  b.className = 'play';
  b.onclick = () => {
    if (video.paused) {
      delete video.dataset.stopped;
      video.play();
    } else {
      video.dataset.stopped = 'yes';
      video.pause();
    }
  };
  video.onplay = video.onpause = label;
  label();
  video.after(b);
  seen.observe(video);
}
