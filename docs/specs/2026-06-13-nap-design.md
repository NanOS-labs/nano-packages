# nap — NanOS Package — design

*Data: 2026-06-13. Cel: menedżer pakietów dla NanOS. Klient w Ruscie, serwer w Django + sqlite.*

## 1. Cel i model

`nap` to menedżer pakietów dla **NanOS** (`~/Projects/NanOS`). Nazwa: **N**anOS **a**pp **p**ackage —
i drzemka. Wzorzec użycia: `nap install doom`.

Model jest **brew-style**, nie apt-style: instalujesz pakiet po nazwie, a klient odpytuje serwer
**na żywo**. Nie ma lokalnego indeksu repo, `nap update` ani `nap search`. Są za to **wersje**
i `nap upgrade`.

Komendy MVP:

| Komenda | Działanie |
|---|---|
| `nap install <name>[@wersja]` | pobierz po HTTP, zweryfikuj sha256, rozpakuj, zarejestruj |
| `nap remove <name>` | odinstaluj (pliki + symlink + rekord), z ochroną zależności |
| `nap list` | wypisz lokalnie zainstalowane pakiety + wersje |
| `nap upgrade [<name>]` | sprawdź nowszą wersję w repo, podmień |

### Fundamenty z NanOS (zweryfikowane w kodzie, nie z docs)

- **Dysk jest zapisywalny w runtime.** Sterownik ext ma pełny zapis: `create`/`mkdir`/`symlink`/
  `unlink`/`write` przez VFS → ext, transakcyjnie przez journal **JBD2**, z htree dir inserts,
  flush przez `writeSectors`. Potwierdzone w `docs/filesystem.md` §1+§5 oraz w kodzie
  (`fs/Vfs.cpp`, `fs/ExtFilesystem.h`, `fs/ext/{BlockCache,ExtAllocator,Journal}.*`).
  Dysk realny to `AtaBlockDevice` (ATA PIO RW); boot uruchamia `extRwSelftest()` (zapis markera +
  e2fsck-clean). → **Trwała instalacja na `/disks/main` działa i przeżywa reboot.**
- **Rust działa w userlandzie.** `rustform` to działająca apka `no_std` (`core`+`alloc`, target
  `user/rust/i686-nanos.json`, `cargo -Z build-std`, staticlib → `mknx` → `.nxe`). `nap` budujemy
  tak samo, ale jako CLI linkowany tylko z `libc.ndl` (bez GUI).
- **Sieć: BSD sockets** (`socket`/`connect`/...) przez `libc.ndl`; jest działający `wget`.
- **Sieć QEMU:** gość `10.0.2.15`, brama/host = **`10.0.2.2`** (user-mode NAT). Django na macOS:8000
  jest osiągalny z NanOS pod `http://10.0.2.2:8000` bez dodatkowych forwardów.
- **Layout instalacji** (`docs/filesystem.md` §2). **Root jest syntetyczny** — fizyczny dysk jest
  zamontowany pod **`/disks/main`**, więc realne ścieżki runtime to `/disks/main/...`:
  - `app` → pliki w `/disks/main/apps/<name>/` + symlink link-farm `/disks/main/bin/<name>.nxe`.
  - `sys` → `/disks/main/nanos/bin/<name>.nxe`.
  - `lib` → `/disks/main/nanos/lib/<name>.ndl`.
  - **Uwaga o symlinku:** sterownik ext rozwiązuje cel symlinku *względem roota własnej partycji*.
    Build (`Makefile:414`: `symlink /bin/$$p.nxe /apps/$$p/$$p.nxe`) zapisuje target
    **`/apps/<name>/<name>.nxe`** (bez prefiksu `/disks/main`). `nap` musi użyć **tego samego**
    formatu targetu, tworząc symlink syscallem pod VFS-ścieżką `/disks/main/bin/<name>.nxe`.
- **TLS to roadmap, nie teraz.** Plan `docs/superpowers/plans/2026-06-13-tls-ssl-ssh-openssl.md`:
  FAZA 0 (CSPRNG) zrobiona, ale port OpenSSL + `wget https` (FAZA 1–2) jeszcze nie. Więc repo na
  czystym HTTP. `http.rs` projektujemy tak, by dało się później dołożyć `libssl.ndl` (poza MVP).
- **Format `.nxe`/`.ndl`**: referencja `docs/nxe-ndl.md` (wydzielony z writing-apps).

## 2. Layout repo

Cały produkt w jednym repo `~/Projects/nano-packages`:

```
nano-packages/
├── server/          # Django + DRF + sqlite (rejestr pakietów)
├── client/          # crate Rust no_std (źródło nap.nxe)
│   ├── Cargo.toml
│   ├── i686-nanos.json
│   └── src/{lib.rs,nanos.rs,http.rs,json.rs,zip.rs,sha256.rs,db.rs,install.rs}
└── docs/specs/
```

Build klienta wymaga drzewa NanOS (Makefile, `libc.ndl.a`, glue). Makefile NanOS dostaje hook
wskazujący na zewnątrz, wzorowany na tym jak wskazuje na `nanos-sdk`:

```makefile
NAP_CLIENT ?= $(HOME)/Projects/nano-packages/client
```

…oraz regułę linkowania `nap.nxe` wzorowaną na regule `rustform` (`Makefile:683-687`), tylko
linkującą `libc.ndl.a` zamiast `libnwui`. `nap` trafia do `USER_PROGS` i `SYS_PROGS`
(→ `/nanos/bin/nap.nxe`).

## 3. Serwer (Django + DRF + sqlite)

### Modele

- **`Package`**: `name` (slug, unikat), `summary`, `kind` ∈ {`app`,`sys`,`lib`}.
- **`Release`**: `package` (FK), `version` (string), `archive` (FileField → ZIP STORE),
  `sha256` + `size` (liczone automatycznie w `Release.save()`), `deps` (JSONField: lista nazw
  pakietów), `created_at`. Unikat `(package, version)`.

Zależności trzymamy jako listę nazw pakietów w `Release.deps` (proste; rozwiązywanie po stronie
klienta). Każda zależność to pakiet `kind=lib` instalowany do `/nanos/lib`.

### REST (DRF)

- `GET /api/v1/packages/<name>/` →
  ```json
  {"name":"doom","kind":"app","summary":"...","latest":"1.2.0",
   "releases":[{"version":"1.2.0","url":"http://.../media/doom-1.2.0.zip",
                "sha256":"...","size":12345,"deps":["libnw"]}]}
  ```
- `GET /api/v1/packages/<name>/<version>/` → pojedynczy release (ten sam kształt jednego wpisu).
- `GET /media/<plik>.zip` → surowy ZIP (Django media serving; w dev `runserver`).

### Admin i pakowanie

- Upload ZIP-a + metadanych przez **Django admin**; `sha256`/`size` liczone w `save()`.
- Management command `pack_bundle` pakujący katalog (np. `/apps/<name>` zbudowany w NanOS `bin/`)
  do **ZIP STORE** (`zip -0` / `zipfile.ZIP_STORED`) i tworzący `Release`. Ułatwia zasilanie repo.

### Format pakietu (ZIP STORE)

ZIP zawiera **czyste pliki** (bez manifestu w środku — metadane są server-side). Ścieżki w ZIP są
względne do bundla, np. dla `doom` (`kind=app`):

```
doom.nxe
doom1.wad
```

Klient mapuje je na cel wg `kind` (sekcja 4). STORE (`method==0`) → rozpakowanie to czysty odczyt
central directory + kopia bajtów.

## 4. Klient (Rust `nap.nxe`)

`no_std` staticlib, alloc nad `malloc` z `libc.ndl`, `panic=abort` (wzorzec z `rustform/nanos.rs`).
Małe, jednofunkcyjne moduły:

| Moduł | Rola | Zależności |
|---|---|---|
| `nanos.rs` | runtime + FFI do libc: `socket/connect/send/recv/close`, `open/write/close/mkdir/symlink/unlink/rename`, `getenv`, `write(2)` do stdout/stderr | libc.ndl |
| `http.rs` | HTTP/1.0 GET: zbuduj request, `Connection: close`, czytaj do EOF, sparsuj status + body | nanos.rs |
| `json.rs` | mini-parser JSON (obiekty/tablice/string/number) — tyle, ile zwraca serwer | — |
| `zip.rs` | reader ZIP STORE: znajdź EOCD → iteruj central directory → `(name, off, size)` → kopia (weryfikuj `method==0`) | — |
| `sha256.rs` | sha256 do weryfikacji integralności pobranego ZIP-a | — |
| `db.rs` | lokalna baza zainstalowanych: `/disks/main/nanos/var/nap/installed.json` (`[{name,version,kind,files:[paths],deps:[...]}]`); zapis przez temp + `rename`; `nap` tworzy `nanos/var/nap/` jeśli brak | nanos.rs, json.rs |
| `install.rs` | orkiestracja install/remove/upgrade: resolve deps, download, verify, unpack, symlink, db | wszystkie |
| `lib.rs` | `nap_main`: parsowanie argv → dispatch komend | install.rs, db.rs |

**Config:** baza repo z env `NAP_REPO`, inaczej z `/disks/main/nanos/config/nap.conf`, domyślnie
`http://10.0.2.2:8000`. DNS niepotrzebny dla domyślnego repo (numeryczny IP); obsługa `host:port`
przez `getaddrinfo` opcjonalna (poza MVP, jeśli komplikuje).

### Przepływ: `nap install doom[@wersja]`

1. `GET /api/v1/packages/doom/` → metadane; wybór wersji (`latest` lub podana `@x.y`).
2. **Rozwiązanie zależności** (DFS, zbiór „in-progress" jako guard na cykle): dla każdej z `deps`,
   jeśli brak w `installed.json` (lub zła wersja) — zainstaluj ją najpierw (rekurencyjnie).
3. `GET release.url` → cały ZIP **do RAM**; policz sha256 i porównaj z `release.sha256`.
4. **Rozpakuj wg `kind`** (tworząc brakujące katalogi `mkdir`):
   - `app`: pliki → `/disks/main/apps/doom/<plik>`; potem symlink pod VFS-ścieżką
     `/disks/main/bin/doom.nxe` o treści targetu **`/apps/doom/doom.nxe`** (patrz uwaga w §1).
   - `sys`: pliki → `/disks/main/nanos/bin/<plik>`.
   - `lib`: pliki → `/disks/main/nanos/lib/<plik>`.
5. Dopisz rekord (nazwa, wersja, kind, lista zapisanych ścieżek, deps) do `installed.json`
   (zapis temp + `rename`).
6. Wypisz potwierdzenie.

### Atomowość i błędy

- **Pobierz w całości do RAM → zweryfikuj sha256 → dopiero potem zapisuj na dysk.** Błąd sieci /
  status ≠ 200 / sha256 mismatch → **nic nie zapisane**, kod wyjścia ≠ 0, czytelny komunikat.
- Jeśli zapis plików zacznie się i padnie (np. ENOSPC) → rollback plików zapisanych dla *tego*
  pakietu (mamy ich listę), bez wpisu do db.
- Już zainstalowane w tej samej wersji → no-op (komunikat); `--force` wymusza reinstall.
- `nap remove <name>`: odmawia, jeśli inny zainstalowany pakiet ma `<name>` w `deps`
  (chyba że `--force`); inaczej kasuje pliki + symlink + rekord w db.
- `nap upgrade [<name>]`: porównaj zainstalowaną wersję z `latest` z repo; jeśli nowsza —
  install nowej + remove starej (lub nadpisanie). Bez argumentu: dla wszystkich z `installed.json`.

## 5. Testy

- **Serwer (Django tests):** auto-liczenie `sha256`/`size` w `save()`; kształt odpowiedzi API
  (`packages/<name>/`, wybór wersji); upload przez admin; `pack_bundle` produkuje poprawny ZIP STORE.
- **Klient (host `cargo test`):** `zip`/`json`/`sha256`/`http`-parser to czyste funkcje →
  testowalne na hoście (moduły bramkowane `cfg`, bez FFI). Wektory: znany ZIP STORE,
  znane sumy sha256, próbki JSON serwera, parsowanie odpowiedzi HTTP.
- **E2E (QEMU headless, recepta z `writing-apps.md` §9):**
  1. Wystartuj dev-serwer Django na hoście (osiągalny pod `10.0.2.2:8000`); zarejestruj mały
     testowy pakiet `hello.zip` (owija przykład `hello` z SDK).
  2. `make image && make run` (headless, `-display none`, monitor socket).
  3. W gościu: `nap install hello`, potem `nap list`, potem uruchom `hello`.
  4. Weryfikacja przez serial/`screendump` → `sips` → PNG.
  5. Reboot → `nap list` nadal pokazuje `hello` (dowód trwałości na ext).

## 6. Kolejność budowy (dla planu)

1. **Serwer**: modele + admin + REST + `pack_bundle` + testy. Działa samodzielnie (curl).
2. **Klient — moduły czyste**: `sha256`, `zip` (STORE), `json`, `http` + testy hostowe.
3. **Klient — runtime/FFI**: `nanos.rs` (alloc, FFI), integracja Makefile NanOS (`NAP_CLIENT`,
   reguła `nap.nxe`), pusty `nap` bootuje i wypisuje wersję.
4. **Klient — `db` + `install`**: install/list end-to-end dla pakietu bez deps.
5. **Deps + remove + upgrade**.
6. **E2E** w QEMU + dowód trwałości po reboocie.

## 7. Poza zakresem (YAGNI)

- TLS/HTTPS (NanOS nie ma TLS — repo po czystym HTTP), IPv6.
- Lokalny indeks repo, `nap search`, `nap update`.
- Kompresja DEFLATE (tylko STORE).
- Podpisy/GPG (integralność = sha256 z metadanych przez zaufany HTTP-kanał).
- Ograniczenia wersji w deps (`>=`, zakresy) — deps to gołe nazwy, bierzemy `latest`.
