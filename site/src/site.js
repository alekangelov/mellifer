// Facts the page uses in more than one place. Before a release, look here.

export const REPO = 'https://github.com/alekangelov/mellifer';

/** Set to the installer's address once there is one: every button changes. */
export const DOWNLOAD = null;

export const CTA = DOWNLOAD
  ? { href: DOWNLOAD, label: 'Download Mellifer' }
  : { href: '/start/', label: 'Get started' };

export const DOCS = [
  ['/docs/', 'Start here'],
  ['/docs/agents/', 'Agents'],
  ['/docs/boxes/', 'Boxes'],
  ['/docs/changes/', 'Reading changes'],
  ['/docs/goals/', 'Goals and crews'],
  ['/docs/commands/', 'Commands'],
  ['/docs/trouble/', 'When something breaks'],
];

export const PAGES = [
  ['/how/', 'How it works'],
  ['/docs/', 'Docs'],
  ['/safety/', 'Safety'],
  ['/works/', 'What works'],
  ['/speed/', 'Numbers'],
  ['/start/', 'Get started'],
];

export const CTA_NOTE = DOWNLOAD
  ? 'Windows and macOS. Free and open source.'
  : 'No installer yet, so bring your own cargo. Free and open source.';

/** The header: pages people look for. The footer has them all. */
export const NAV = [
  ['/how/', 'How it works'],
  ['/docs/agents/', 'Agents'],
  ['/docs/boxes/', 'Boxes'],
  ['/docs/', 'Docs'],
];
