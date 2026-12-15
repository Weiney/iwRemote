/** Remote (host) path helpers. Paths use the host's separator from FsListResult.sep. */

/** Child path of `dir`. dir "" is the Windows virtual root (drive list). */
export function joinRemotePath(dir: string, name: string, sep: string): string {
  if (dir === "") return sep === "\\" && /^[A-Za-z]:$/.test(name) ? name + sep : name;
  return dir.endsWith(sep) ? dir + name : dir + sep + name;
}

export interface Crumb {
  /** "" for the Windows virtual root (the UI shows "此电脑"). */
  label: string;
  path: string;
}

function stripTrailingSep(p: string, sep: string): string {
  if (p.length <= 1) return p;
  if (sep === "\\" && /^[A-Za-z]:\\$/.test(p)) return p;
  let end = p.length;
  while (end > 1 && p[end - 1] === sep) {
    if (sep === "\\" && end === 3 && p[1] === ":") break;
    end--;
  }
  return p.slice(0, end);
}

export function breadcrumbs(path: string, sep: string, rootPath?: string | null): Crumb[] {
  if (path === "") {
    return [{ label: "", path: "" }];
  }
  if (rootPath) {
    const cleanRoot = stripTrailingSep(rootPath, sep);
    const cleanPath = stripTrailingSep(path, sep);
    const caseInsensitive = sep === "\\";
    const cmpRoot = caseInsensitive ? cleanRoot.toLowerCase() : cleanRoot;
    const cmpPath = caseInsensitive ? cleanPath.toLowerCase() : cleanPath;
    const rootPrefix = cmpRoot.endsWith(sep) ? cmpRoot : cmpRoot + sep;

    if (cmpPath === cmpRoot || cmpPath.startsWith(rootPrefix)) {
      const rootParts = cleanRoot.split(sep).filter(Boolean);
      const rootLabel = rootParts.length > 0 ? rootParts[rootParts.length - 1]! : cleanRoot;
      const out: Crumb[] = [{ label: rootLabel, path: cleanRoot }];
      const tail = cmpPath === cmpRoot ? "" : cleanPath.slice(cleanRoot.length);
      const relParts = tail.split(sep).filter(Boolean);
      let acc = cleanRoot;
      for (const part of relParts) {
        acc = joinRemotePath(acc, part, sep);
        out.push({ label: part, path: acc });
      }
      return out;
    }
  }

  const parts = path.split(sep).filter(Boolean);
  if (sep === "\\") {
    const out: Crumb[] = [{ label: "", path: "" }];
    let acc = "";
    for (const [i, part] of parts.entries()) {
      acc = i === 0 ? part + sep : joinRemotePath(acc, part, sep);
      out.push({ label: part, path: acc });
    }
    return out;
  }
  const out: Crumb[] = [{ label: sep, path: sep }];
  let acc = sep;
  for (const part of parts) {
    acc = joinRemotePath(acc, part, sep);
    out.push({ label: part, path: acc });
  }
  return out;
}
