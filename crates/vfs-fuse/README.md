# vfs-fuse

FUSE-адаптер для монтирования виртуальной файловой системы из [`vfs-core`](../vfs-core)
в пространство пользователя Linux (read only).

Адаптер связывает интерфейс `fuser::Filesystem` с маршрутизатором `Vfs`,
транслируя числовые `inode` ядра Linux в строковые пути VFS и обратно.
Для демонстрации маршрутизации по префиксам при запуске одновременно подключаются
две файловые системы:
- [`memfs`](../memfs) в корень `/` (с тестовым файлом `/memnote.txt`);
- [`cpiofs`](../cpiofs) с содержимым архива CPIO `newc` по указанному префиксу
  (по умолчанию `/cpio`).

## Системные зависимости

Для сборки и монтирования требуется библиотека FUSE3 и утилита `fusermount3`:

```bash
# Ubuntu / Debian
sudo apt update && sudo apt install -y fuse3 libfuse3-dev pkg-config

# Fedora / RHEL
sudo dnf install -y fuse3 fuse3-devel pkgconf-pkg-config

# Arch
sudo pacman -S fuse3 pkgconf
```

## Запуск и монтирование

```bash
cargo run -p vfs-fuse -- <archive.cpio> <mount_point> [cpio_prefix]
```

```bash
cargo run -p vfs-fuse -- sample.cpio /tmp/rustvfs
```

Также можно указать произвольный одноуровневый префикс для архива (например, `/archive`):

```bash
cargo run -p vfs-fuse -- sample.cpio /tmp/rustvfs /archive
```

После запуска содержимое обеих файловых систем доступно стандартным утилитам Linux
в соседнем терминале:

```bash
ls -la /tmp/rustvfs
cat /tmp/rustvfs/memnote.txt
cat /tmp/rustvfs/cpio/docs/readme.txt
```

Для остановки:
1. нажмите `Ctrl+C` в терминале с запущенным процессом;
2. размонтируйте каталог, выполнив `fusermount -u /tmp/rustvfs`.

## Реализованные операции и ограничения

- Поддерживаются базовые операции чтения: `lookup`, `getattr`, `readdir`, `open` и `read`.
- В `readdir` добавляются дочерние точки монтирования из
  `Vfs::registered_prefixes()`, чтобы примонтированные подкаталоги отображались в `ls`.
- Префикс для `cpiofs` должен быть одноуровневым абсолютным путём (например, `/cpio` или `/archive`).
- Файловая система монтируется с флагом `MountOption::RO` (read only);
  любые попытки записи или изменения метаданных отклоняются ядром.
- Таблица соответствия `inode <-> путь` хранится в оперативной памяти на время
  жизни процесса монтирования; корневой каталог `/` всегда имеет `inode = 1`.
