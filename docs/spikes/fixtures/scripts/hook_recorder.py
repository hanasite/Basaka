import sys, os, json, time, uuid
def main():
    event = sys.argv[1] if len(sys.argv) > 1 else 'unknown'
    tag = sys.argv[2] if len(sys.argv) > 2 else ''
    exit_code = int(sys.argv[3]) if len(sys.argv) > 3 else 0
    raw = sys.stdin.buffer.read()
    try:
        parsed = json.loads(raw.decode('utf-8'))
    except Exception as e:
        parsed = {'_parse_error': str(e), '_raw': raw.decode('utf-8', 'replace')}
    env_keep = {}
    for k in ['CLAUDE_PROJECT_DIR','CLAUDE_ENV_FILE','CLAUDE_CODE_SESSION_ID','SESSION_ID','SHELL','COMSPEC','PWD','PWD_UNIX','MSYSTEM']:
        if k in os.environ:
            env_keep[k] = os.environ[k]
    rec = {
        '_probe_env': {k: v for k, v in os.environ.items() if k.startswith(('TEST_', 'PROJECT_', 'CLI_'))},
        '_received_at': time.strftime('%Y-%m-%dT%H:%M:%S', time.gmtime()) + 'Z',
        '_tag': tag,
        '_hook_event_label': event,
        '_pid': os.getpid(),
        '_ppid': os.getppid(),
        '_cwd': os.getcwd(),
        '_env': env_keep,
        'stdin_raw_len': len(raw),
        'stdin': parsed,
    }
    logp = os.environ.get('BASAKA_HOOK_LOG', r'C:/path/to/probe/evidence/hook-log.jsonl')
    with open(logp, 'a', encoding='utf-8') as f:
        f.write(json.dumps(rec, ensure_ascii=False) + '\n')
    if exit_code:
        sys.stderr.write('RECORDER_STDERR exit=%d tag=%s event=%s\n' % (exit_code, tag, event))
    sys.exit(exit_code)

if __name__ == '__main__':
    main()
