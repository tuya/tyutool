// Persist portable names with an explicit ./ prefix. Never pass this notation
// to the flash backend or resolve a bare browser filename against the cwd.
export function isProjectPath(path: string) {
  return (
    path.startsWith("./") &&
    path
      .slice(2)
      .split("/")
      .every(
        (part) =>
          part.length > 0 &&
          !/[. ]$/.test(part) &&
          !/[\\:]/.test(part) &&
          !Array.from(part).some((c) => c.charCodeAt(0) < 32) &&
          !/^(con|prn|aux|nul|com\d|lpt\d)(\.|$)/i.test(part),
      )
  );
}

function prefix(root: string) {
  if (/^[a-z]:[\\/]|^\\\\/i.test(root))
    return root.replace(/[\\/]+$/, "") + "\\";
  // A webkitdirectory selection exposes only the top-level folder name.
  if (root && !root.includes("/") && isProjectPath("./" + root))
    return root + "/";
  return root.startsWith("/") ? root.replace(/\/+$/, "") + "/" : "";
}

export function relativeFirmware(root: string, path: string) {
  const base = prefix(root);
  if (!base || !path.startsWith(base)) return path;
  const tail = path.slice(base.length);
  const relative =
    "./" + (base.endsWith("\\") ? tail.split("\\").join("/") : tail);
  return isProjectPath(relative) ? relative : path;
}

export function resolveFirmware(root: string, path: string) {
  if (!path.startsWith("./")) return path;
  const base = prefix(root);
  if (!base || !isProjectPath(path)) return "";
  return base + path.slice(2).split("/").join(base.slice(-1));
}

// A browser exposes folder-relative names only after the user picks a folder.
// Bare file selections have no parent information. Never guess among duplicates.
export function matchFolder(files: File[], paths: string[]) {
  const exact = new Map<string, File>();
  const unique = new Map<string, File | null>();
  for (const file of files) {
    const name = folderPath(file);
    if (!isProjectPath(name)) continue;
    exact.set(name, file);
    unique.set(file.name, unique.has(file.name) ? null : file);
  }
  return paths.map(
    (path) =>
      (isProjectPath(path) ? exact.get(path) : unique.get(path)) ?? null,
  );
}

export function folderPath(file: File) {
  return "./" + file.webkitRelativePath.split("/").slice(1).join("/");
}
