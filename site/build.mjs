// Builds the site into target/site: the pages and media as they are, docs/*.md through docs.html.
import { cp, readFile, readdir, rm, mkdir, writeFile } from 'node:fs/promises';
import { marked } from 'marked';

const SITE = new URL('./', import.meta.url);
const OUT = new URL('../target/site/', SITE);
const REPO = 'https://github.com/isarns/wingspan/blob/main/site/docs/';

// The sidebar, in reading order. A file missing here, or listed without a file, fails the build.
const NAV = {
  Start: { install: 'Install', shortcuts: 'Shortcuts', 'mac-setup': 'Mac-like setup' },
  'Use it': {
    'full-screen': 'Full screen and Fill',
    spaces: 'Spaces and screens',
    'mission-control': 'Mission Control',
    settings: 'Settings',
  },
  Help: {
    faq: 'FAQ',
    troubleshooting: 'Troubleshooting',
    limits: 'Known limits',
    updates: 'Updates and privacy',
  },
};
const ORDER = Object.values(NAV).flatMap((group) => Object.entries(group));

const escape = (s) => s.replace(/[&<>"]/g, (c) => `&#${c.charCodeAt(0)};`);
const plain = (html) => html.replace(/<[^>]+>/g, '');
// The same anchors as GitHub gives the headings, so a link works in both places.
const slug = (html) =>
  plain(html).replace(/&[^;]+;/g, '').toLowerCase().replace(/[^\p{L}\p{N}\s_-]/gu, '').replace(/\s/g, '-');

const KEY = String.raw`(?:Win|Ctrl|Alt|Shift|Cmd|Fn|Esc|Tab|Enter|Space|F\d+|F|R|S|D|←/→|[←→↑↓])`;
const KEYS = new RegExp(`^${KEY}(?:\\+${KEY})*$`);
export const keys = (text) =>
  KEYS.test(text)
    ? `<kbd class="keys">${text.split('+').map((k) => `<kbd>${k}</kbd>`).join('+')}</kbd>`
    : `<code>${escape(text)}</code>`;

let toc;
marked.use({
  renderer: {
    heading({ tokens, depth }) {
      const html = this.parser.parseInline(tokens);
      const id = slug(html);
      if (depth === 2) toc.push(`<li><a href="#${id}">${html}</a></li>`);
      return depth === 1 ? `<h1>${html}</h1>\n` : `<h${depth} id="${id}">${html}</h${depth}>\n`;
    },
    codespan: ({ text }) => keys(text),
    link({ href, tokens }) {
      const to = href.replace(/^README\.md/, 'index.html').replace(/^([\w-]+)\.md/, '$1.html');
      return `<a href="${escape(to)}">${this.parser.parseInline(tokens)}</a>`;
    },
  },
});

const sidebar = (current) =>
  Object.entries(NAV)
    .map(([group, pages]) => {
      const items = Object.entries(pages).map(
        ([file, title]) =>
          `<li><a href="${file}.html"${file === current ? ' aria-current="page"' : ''}>${title}</a></li>`,
      );
      return `<p>${group}</p>\n<ul>\n${items.join('\n')}\n</ul>`;
    })
    .join('\n');

const step = (page, rel) =>
  page ? `<a rel="${rel}" href="${page[0]}.html"><span>${rel === 'prev' ? 'Previous' : 'Next'}</span> ${page[1]}</a>` : '';

const files = (await readdir(new URL('docs/', SITE))).map((f) => f.replace(/\.md$/, '')).sort();
const listed = ['README', ...ORDER.map(([file]) => file)].sort();
if (files.join() !== listed.join()) throw new Error(`docs/ holds ${files}, but the sidebar lists ${listed}`);

await rm(OUT, { recursive: true, force: true });
await mkdir(new URL('docs/', OUT), { recursive: true });
for (const f of ['index.html', '404.html', 'style.css', 'demo.js', 'media']) {
  await cp(new URL(f, SITE), new URL(f, OUT), { recursive: true });
}

const template = await readFile(new URL('docs.html', SITE), 'utf8');
for (const file of files) {
  toc = [];
  const source = await readFile(new URL(`docs/${file}.md`, SITE), 'utf8');
  const content = marked.parse(source);
  const name = file === 'README' ? 'index' : file;
  const at = ORDER.findIndex(([f]) => f === file);
  const values = {
    title: escape(source.match(/^# (.+)/)[1]),
    description: plain(content.match(/<p>(.*?)<\/p>/s)[1]).trim(),
    url: name === 'index' ? '' : `${name}.html`,
    sidebar: sidebar(file),
    content,
    toc: toc.length > 2 && file !== 'README' ? `<p>On this page</p>\n<ul>\n${toc.join('\n')}\n</ul>` : '',
    steps: step(ORDER[at - 1], 'prev') + step(ORDER[at + 1], 'next'),
    source: `${REPO}${file}.md`,
  };
  const page = template.replace(/\{\{(\w+)\}\}/g, (_, key) => values[key]);
  await writeFile(new URL(`docs/${name}.html`, OUT), page);
}
console.log(`target/site: ${files.length} docs pages`);
