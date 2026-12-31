import {afterEach, expect, test} from 'bun:test';
import {getFormatLocale, setLanguage, subscribeLanguage, t} from '.';

afterEach(() => setLanguage('en'));

test('English remains the default and missing translations remain visible', () => {
	expect(t('Home')).toBe('Home');
	setLanguage('zh-CN');
	expect(t('Home')).toBe('首页');
	expect(t('A message absent from the catalog')).toBe(
		'A message absent from the catalog'
	);
});

test('saved zh and zh-Hans values select Simplified Chinese', () => {
	for (const locale of ['zh', 'zh-CN', 'zh_Hans']) {
		setLanguage(locale);
		expect(t('Storage')).toBe('存储');
		expect(getFormatLocale()).toBe('zh-CN');
	}
	setLanguage('fr');
	expect(t('Storage')).toBe('Storage');
});

test('switching languages notifies once and unsubscribe removes the listener', () => {
	let calls = 0;
	const unsubscribe = subscribeLanguage(() => calls++);
	setLanguage('zh');
	setLanguage('zh-CN');
	expect(calls).toBe(1);
	unsubscribe();
	setLanguage('en');
	expect(calls).toBe(1);
});

test('dynamic counts use a complete message', () => {
	setLanguage('zh-CN');
	expect(t('{count} unique files', {count: 4})).toBe('4 份不同内容');
});
