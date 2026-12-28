import zhCN from './zh-CN.json';

type Language = 'en' | 'zh-CN';
let language: Language = 'en';
const listeners = new Set<() => void>();
const messages: Readonly<Record<string, string>> = zhCN;

export function setLanguage(value: string) {
	const next = /^zh(?:[-_]CN|[-_]Hans)?$/i.test(value) ? 'zh-CN' : 'en';
	if (language === next) return;
	language = next;
	for (const listener of listeners) listener();
}

export function getLanguage(): Language {
	return language;
}
export function getFormatLocale() {
	return language === 'zh-CN' ? 'zh-CN' : 'en-US';
}
export function subscribeLanguage(listener: () => void) {
	listeners.add(listener);
	return () => {
		listeners.delete(listener);
	};
}

/** Only explicit interface messages pass through this function. */
export function t(
	message: string,
	values: Record<string, string | number> = {}
): string {
	const text =
		language === 'zh-CN' ? (messages[message] ?? message) : message;
	return text.replace(/\{(\w+)\}/g, (token, name: string) =>
		String(values[name] ?? token)
	);
}
