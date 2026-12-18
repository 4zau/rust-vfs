# vfs-fuse

FUSE-адаптер для монтирования виртуальной файловой системы из [`vfs-core`](../vfs-core)
в пространство пользователя Linux (read only).

Адаптер связывает интерфейс `fuser::Filesystem` с маршрутизатором `Vfs`,
транслируя числовые `inode` ядра Linux в строковые пути VFS и обратно.
В текущей реализации при запуске в корень `/` подключается архив CPIO `newc`
через [`cpiofs`](../cpiofs).

## Системные зависимости

Для сборки и монтирования требуется FUSE3 и утилита `fusermount3`:

```bash
# Ubuntu / Debian
sudo apt update && sudo apt install -y fuse3 libfuse3-dev pkg-config

# Fedora / RHEL
sudo dnf install -y fuse3 fuse3-devel pkgconf-pkg-config

# Arch
sudo pacman -S fuse3 pkgconf
```

## Запуск и монтирование

Пример монтирует демонстрационный архив `sample.cpio` из корня репозитория
в каталог `/tmp/rustvfs`:

```bash
cargo run -p vfs-fuse -- sample.cpio /tmp/rustvfs
```

После запуска содержимое архива доступно стандартным утилитам Linux
в соседнем терминале:

```bash
ls -la /tmp/rustvfs
cat /tmp/rustvfs/docs/readme.txt
```

Для остановки:
1. нажмите `Ctrl+C` в терминале с запущенным процессом
2. размонтируйте каталог выполнив `fusermount -u /tmp/rustvfs`


## Реализованные операции и ограничения

- Поддерживаются базовые операции чтения: `lookup`, `getattr`, `readdir`, `open` и `read`.
- Файловая система монтируется с флагом `MountOption::RO` (read only);
  любые попытки записи или изменения метаданных отклоняются ядром.
- Таблица соответствия `inode <-> путь` хранится в оперативной памяти на время
  жизни процесса монтирования; корневой каталог `/` всегда имеет `inode = 1`.
