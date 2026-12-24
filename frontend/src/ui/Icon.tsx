export type IconName = 'overview' | 'leads' | 'visits' | 'alerts' | 'projects' | 'campaigns' | 'connection' | 'settings' | 'users' | 'more'

/** Only next to a word. The pictures are in public/assets/icons.svg. */
export const Icon = ({ name }: { name: IconName }) => <span className={`icon ${name}`} aria-hidden="true" />
