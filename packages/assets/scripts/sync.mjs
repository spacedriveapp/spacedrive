/*
 * Copies the raw files from the top-level `assets/` folder into `icons` and `images` next to
 * this package.json, so `@sd/assets/icons/*` and `@sd/assets/images/*` resolve inside the
 * package on every platform, in a packed tarball, and under Metro. The copies are ignored by git.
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

for (const folder of canonicalFolders) {
	const target = join(packageRoot, folder);
	await fs.rm(target, { recursive: true, force: true });
	await fs.cp(join(canonicalRoot, folder), target, { recursive: true });
}
