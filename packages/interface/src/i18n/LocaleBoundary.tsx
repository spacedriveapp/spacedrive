import {
	Fragment,
	useLayoutEffect,
	useSyncExternalStore,
	type ReactNode
} from 'react';
import {getLanguage, setLanguage, subscribeLanguage} from '.';
import {useAppConfig} from '../Settings/useConfig';

/** Remount interface surfaces when the saved application language changes. */
export function LocaleBoundary({children}: {children: ReactNode}) {
	const {config} = useAppConfig();
	const language = useSyncExternalStore(
		subscribeLanguage,
		getLanguage,
		() => 'en'
	);
	useLayoutEffect(() => {
		setLanguage(config?.preferences?.language ?? 'en');
	}, [config?.preferences?.language]);
	return <Fragment key={language}>{children}</Fragment>;
}
