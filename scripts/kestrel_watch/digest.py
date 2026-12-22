"""The digest: Markdown for one run, added to the file of the day."""
import datetime, os

from .untrusted import clean, md

def digest(read, failed, note):
    out = [f'## {datetime.datetime.now():%H:%M}\n']
    if note:
        out.append(f'**{md(note)}**\n')
    for r in read:
        if not r['new']:
            continue
        out.append(f'### {md(r["watch"]["name"])}\n')
        if r['skipped']:
            out.append(f'First run: {r["skipped"]} older items are not shown.\n')
        for i in r['new']:
            title = f'[{md(i["title"])}](<{i["link"]}>)' if i['link'] else md(i['title'])
            out.append(f'- {title}' + (f' ({i["date"]})' if i['date'] else '') + (f': {md(i["summary"])}' if i.get('summary') else ''))
        out.append('')
    if failed:
        out.append('Could not be read: ' + '; '.join(f'{md(n)} ({md(clean(why, 200))})' for n, why in failed) + '\n')
    return '\n'.join(out) + '\n'


def append_digest(folder, text):
    now = datetime.datetime.now()
    file = folder / f'{now:%Y-%m-%d}.md'
    with os.fdopen(os.open(file, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600), 'w', encoding='utf-8') as f:
        if os.fstat(f.fileno()).st_size == 0:
            f.write(f'# Digest {now:%Y-%m-%d}\n\nTitles and summaries come from the web. Check the link before you rely on one.\n\n')
        f.write(text)
        f.flush()
        os.fsync(f.fileno())
    return file
