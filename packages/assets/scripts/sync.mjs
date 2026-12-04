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

// Staged beside the folders, outside the package's `files` list, so an interrupted run never ships.
const staging = join(packageRoot, '.sync');
await fs.mkdir(staging, { recursive: true });

for (const folder of canonicalFolders) {
	const source = join(canonicalRoot, folder);
	const target = join(packageRoot, folder);
	await fs.mkdir(target, { recursive: true });

	const names = await fs.readdir(source);
	const existing = new Set(await fs.readdir(target));
	for (const name of names) {
		// An exact name match only: on a case-insensitive disk, a read of `folder.webp` would find `Folder.webp`.
		const current = existing.has(name) ? await read(join(target, name)) : null;
		const wanted = await fs.readFile(join(source, name));
		if (current && wanted.equals(current)) continue;
		if (!existing.has(name)) {
			const old = [...existing].find((other) => other.toLowerCase() === name.toLowerCase());
			if (old) {
				await fs.rm(join(target, old), { force: true });
				existing.delete(old);
			}
		}
		const temporary = join(staging, `${folder}-${name}.${process.pid}`);
		await fs.writeFile(temporary, wanted);
		await fs.rename(temporary, join(target, name));
	}

	const wantedNames = new Set(names);
	for (const name of existing) {
		if (!wantedNames.has(name)) await fs.rm(join(target, name), { recursive: true, force: true });
	}
}
