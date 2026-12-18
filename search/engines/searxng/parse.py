"""SearXNG JSON API: {"results": [{"title", "url", "content", "engines"}]}"""
import json

def parse(page, cfg):
    try: data = json.loads(page)
    except ValueError: return []
    return [{'title': r.get('title', ''), 'url': r.get('url', ''), 'snippet': r.get('content', '') or ''}
            for r in data.get('results', []) if isinstance(r, dict)]
