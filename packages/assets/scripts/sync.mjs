/*
 * Copies the raw files from the top-level `assets/` folder into `icons` and `images` next to
 * this package.json, so `@sd/assets/icons/*` and `@sd/assets/images/*` resolve inside the
 * package on every platform, in a packed tarball, and under Metro. The copies are ignored by git.
 *
 * Unchanged files stay in place and a changed file is replaced by a rename, so a build that is
 * reading the folder while another app starts its sync never sees a file missing.
 *
 * Runs from the root postinstall, before `gen` and `pack`, and before the apps dev and build
 * scripts. Run it by hand after you change `assets/`.
 */
import fs from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const canonicalFolders = ['icons', 'images'];

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), '..');
const canonicalRoot = join(packageRoot, '..', '..', 'assets');

const read = (path) => fs.readFile(path).catch(() => null);

for (const folder of canonicalFolders) {
	const source = join(canonicalRoot, folder);
	const target = join(packageRoot, folder);
	await fs.mkdir(target, { recursive: true });

	const names = await fs.readdir(source);
	for (const name of names) {
		const [wanted, current] = await Promise.all([read(join(source, name)), read(join(target, name))]);
		if (current && wanted.equals(current)) continue;
		const temporary = join(target, `.${name}.${process.pid}.tmp`);
		await fs.writeFile(temporary, wanted);
		await fs.rename(temporary, join(target, name));
	}

	for (const name of await fs.readdir(target)) {
		if (!names.includes(name) && !name.endsWith('.tmp')) await fs.rm(join(target, name), { recursive: true, force: true });
	}
}
