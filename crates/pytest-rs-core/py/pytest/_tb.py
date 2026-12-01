"""pytest-style traceback formatting (--tb=long/short/line/native/no).

Long style shows the failing frame's function source with `>` on the
failing line and `E` prefixed exception lines, like pytest.
"""

import ast
import inspect
import linecache
import os
import tokenize
import traceback
import warnings
from bisect import bisect_right

# Set by the engine when terminal color is on; gates pygments highlighting
# and the red/bold markup below.
_color = False

# Parsed-AST cache for _statement_end_lineno, keyed by filename: re-parsing
# the whole file per traceback frame would be wasteful when many failures
# share a file (e.g. a parametrized test). Cleared per run isn't needed —
# source files don't change mid-process.
_ast_cache: dict = {}


def _get_statement_startend2(lineno, node):
    """Port of upstream's _pytest._code.source.get_statement_startend2: the
    (0-indexed start, exclusive end-or-None) line range of the smallest
    statement covering 0-indexed `lineno`."""
    values = []
    for x in ast.walk(node):
        if isinstance(x, ast.stmt | ast.ExceptHandler):
            if isinstance(x, ast.ClassDef | ast.FunctionDef | ast.AsyncFunctionDef):
                for d in x.decorator_list:
                    values.append(d.lineno - 1)
            values.append(x.lineno - 1)
            for name in ("finalbody", "orelse"):
                val = getattr(x, name, None)
                if val:
                    values.append(val[0].lineno - 1 - 1)
    values.sort()
    insert_index = bisect_right(values, lineno)
    start = values[insert_index - 1]
    end = None if insert_index >= len(values) else values[insert_index]
    return start, end


def _statement_end_lineno(filename, lineno):
    """Absolute 1-indexed end line (inclusive) of the smallest statement
    covering absolute 1-indexed `lineno` in `filename` — matching upstream's
    getstatementrange_ast, so a multi-line failing statement (e.g. a call
    spanning several lines) shows its continuation lines as context instead
    of being cut off right after `lineno`. Falls back to `lineno` (a single
    displayed line, today's behavior) on any parse failure."""
    try:
        cached = _ast_cache.get(filename)
        if cached is None:
            lines = linecache.getlines(filename)
            if not lines:
                return lineno
            stripped = [line.rstrip() for line in lines]
            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                astnode = ast.parse("\n".join(stripped), filename, "exec")
            cached = (stripped, astnode)
            _ast_cache[filename] = cached
        stripped, astnode = cached
        start, end = _get_statement_startend2(lineno - 1, astnode)
        if end is None:
            end = len(stripped)
        if end > start + 1:
            block_finder = inspect.BlockFinder()
            block_finder.started = bool(stripped[start]) and stripped[start][0].isspace()
            it = (x + "\n" for x in stripped[start:end])
            try:
                for tok in tokenize.generate_tokens(lambda: next(it)):
                    block_finder.tokeneater(*tok)
            except (inspect.EndOfBlock, IndentationError):
                end = block_finder.last + start
            except Exception:
                pass
        while end:
            line = stripped[end - 1].lstrip()
            if line.startswith("#") or not line:
                end -= 1
            else:
                break
        return max(end, lineno)
    except Exception:
        return lineno


def set_color(on):
    global _color
    _color = on


# --code-highlight=no: colored output without pygments source highlighting.
_code_highlight = True


def set_code_highlight(on):
    global _code_highlight
    _code_highlight = on


# Set by the engine for -l / --showlocals: render each frame's locals.
_showlocals = False


def set_showlocals(on):
    global _showlocals
    _showlocals = on


# Set by the engine for --full-trace: render every frame (no __tracebackhide__
# cutting) in long style, matching pytest's fulltrace behaviour.
_fulltrace = False


def set_fulltrace(on):
    global _fulltrace
    _fulltrace = on


# Set by the engine from verbosity (True unless -vvv): truncate each frame's
# own call-argument reprs, matching pytest's `truncate_args`.
_truncate_args = True


def set_truncate_args(on):
    global _truncate_args
    _truncate_args = on


def _format_args_line(frame):
    """pytest's repr_args + ReprFuncArgs.toterminal: "name = <saferepr>" for
    each of the frame's own call arguments (not all locals — long style only,
    always on regardless of -l/--showlocals), joined with ", " and wrapped at
    the terminal width, followed by a blank line."""
    from _pytest._io import get_terminal_width
    from _pytest._io.saferepr import saferepr, saferepr_unlimited

    code = frame.f_code
    argcount = (
        code.co_argcount
        + (code.co_flags & inspect.CO_VARARGS)
        + (code.co_flags & inspect.CO_VARKEYWORDS)
    )
    args = []
    for name in code.co_varnames[:argcount]:
        try:
            value = frame.f_locals[name]
        except KeyError:
            continue
        repr_fn = saferepr if _truncate_args else saferepr_unlimited
        args.append((name, repr_fn(value)))
    if not args:
        return []
    width = get_terminal_width()
    lines = []
    linesofar = ""
    for name, value in args:
        ns = f"{name} = {value}"
        if len(ns) + len(linesofar) + 2 > width:
            if linesofar:
                lines.append(linesofar)
            linesofar = ns
        else:
            linesofar = f"{linesofar}, {ns}" if linesofar else ns
    if linesofar:
        lines.append(linesofar)
    lines.append("")
    return lines


def _format_locals(frame, indent):
    """pytest's repr_locals: "<name:<10> = <saferepr>" per local, sorted,
    skipping assertion-rewrite temporaries (names starting with "@")."""
    if not _showlocals:
        return []
    from _pytest._io.saferepr import saferepr

    lines = []
    for name in sorted(k for k in frame.f_locals if not k.startswith("@")):
        if name == "__builtins__":
            lines.append(f"{indent}__builtins__ = <builtins>")
            continue
        lines.append(f"{indent}{name:<10} = {saferepr(frame.f_locals[name])}")
    return lines


def _markup(text, *codes):
    if not _color:
        return text
    return "".join(f"\x1b[{c}m" for c in codes) + text + "\x1b[0m"


def validate_theme():
    """An error message when PYTEST_THEME / PYTEST_THEME_MODE is invalid
    (only checked when color is on), else None — pytest's startup check."""
    if not _color:
        return None
    theme = os.getenv("PYTEST_THEME")
    if theme is not None:
        try:
            from pygments.styles import get_style_by_name

            get_style_by_name(theme)
        except Exception:
            return (
                f"PYTEST_THEME environment variable has an invalid value: {theme!r}. "
                "Hint: See available pygments styles with `pygmentize -L styles`."
            )
    mode = os.getenv("PYTEST_THEME_MODE")
    if mode is not None and mode not in ("dark", "light"):
        return (
            f"PYTEST_THEME_MODE environment variable has an invalid value: {mode!r}. "
            "The allowed values are 'dark' (default) and 'light'."
        )
    return None


def _highlight(source):
    """pytest's TerminalWriter._highlight: pygments terminal colors with a
    leading reset, plain passthrough when color or --code-highlight is off,
    or pygments fails."""
    if not _color or not _code_highlight:
        return source
    try:
        from pygments import highlight as pygments_highlight
        from pygments.formatters.terminal import TerminalFormatter
        from pygments.lexers.python import PythonLexer

        mode = os.getenv("PYTEST_THEME_MODE", "dark")
        style = os.getenv("PYTEST_THEME")
        highlighted = pygments_highlight(
            source, PythonLexer(), TerminalFormatter(bg=mode, style=style)
        )
        if highlighted.endswith("\n") and not source.endswith("\n"):
            highlighted = highlighted[:-1]
        return "\x1b[0m" + highlighted
    except Exception:
        return source


def _visible_frames(exc):
    frames = []
    tb = exc.__traceback__
    while tb is not None:
        frame = tb.tb_frame
        hidden = frame.f_locals.get("__tracebackhide__") or frame.f_globals.get("__tracebackhide__")
        if _fulltrace or not hidden:
            frames.append((frame, tb.tb_lineno))
        tb = tb.tb_next
    return frames


def _relpath(path):
    try:
        rel = os.path.relpath(path)
    except ValueError:
        return path
    return rel if not rel.startswith("..") else path


def _exconly(exc):
    """Full exconly(tryshort=True) text, matching CPython pytest's
    ExceptionInfo.exconly(tryshort=True)."""
    text = "".join(traceback.format_exception_only(type(exc), exc)).rstrip("\n")
    try:
        # pytest's exconly(tryshort=True) quirk: the prefix is stripped only
        # when saferepr(exc) starts with "AssertionError('assert " — a quote
        # anywhere in the message flips repr to double quotes and the
        # "AssertionError: " stays. str()/repr() can themselves raise (a
        # failing __repr__), so guard them and keep format_exception_only's
        # safe "<exception str() failed>" text in that case.
        from _pytest._io.saferepr import saferepr as _saferepr

        tryshort = (
            isinstance(exc, AssertionError)
            and str(exc).startswith("assert")
            and _saferepr(exc).startswith("AssertionError('assert ")
        )
    except Exception:
        tryshort = False
    if tryshort:
        text = str(exc)
    return text


def _exception_lines(exc):
    text = _exconly(exc)
    return text.splitlines() or [type(exc).__name__]


def _source_block(frame, lineno):
    """The frame's source from its definition to the failing line, dedented
    to the definition's indentation (pytest), the whole block
    pygments-highlighted, '>' marking the failing line.

    Returns (lines, fail_indent): fail_indent is the displayed indentation
    of the failing line — pytest aligns the E lines under it."""
    code = frame.f_code
    if code.co_name == "<module>":
        # inspect.getsourcelines on a module code object stops after the first
        # statement (getblock); a module "block" is the whole file up to the
        # failing line, so read it directly (start=1, the file's first line).
        source = linecache.getlines(code.co_filename)
        start = 1 if source else None
    else:
        try:
            source, start = inspect.getsourcelines(code)
        except (OSError, TypeError):
            source, start = [], None
    prefixes = []
    contents = []
    fail_indent = 4
    if start is not None and source:
        first = source[0]
        dedent = len(first) - len(first.lstrip())

        def strip_indent(raw):
            i = 0
            while i < dedent and i < len(raw) and raw[i] == " ":
                i += 1
            return raw[i:]

        # A multi-line failing statement (e.g. a call spanning several
        # lines) has f_lineno at its first line but should still show its
        # continuation lines as context, like upstream.
        stmt_end = _statement_end_lineno(code.co_filename, lineno)
        for offset, raw in enumerate(source):
            current = start + offset
            if current > stmt_end:
                break
            content = strip_indent(raw.rstrip())
            if current == lineno:
                prefixes.append(">   ")
                fail_indent = len(content) - len(content.lstrip())
            else:
                prefixes.append("    ")
            contents.append(content)
    else:
        stripped = linecache.getline(code.co_filename, lineno).rstrip()
        if stripped:
            prefixes.append(">   ")
            contents.append(stripped.lstrip())
    highlighted = _highlight("\n".join(contents)).split("\n")
    lines = [f"{prefix}{line}" for prefix, line in zip(prefixes, highlighted)]
    return lines, fail_indent


def _location_line(code, lineno, suffix):
    """ "relpath:lineno: suffix" with the path bold red under color."""
    return f"{_markup(_relpath(code.co_filename), 1, 31)}:{lineno}: {suffix}"


def _format_short_frame(frame, lineno):
    code = frame.f_code
    source = linecache.getline(code.co_filename, lineno).strip()
    lines = [_location_line(code, lineno, f"in {code.co_name}").rstrip()]
    if source:
        lines.append(f"    {_highlight(source)}")
    return lines


def raise_location(exc):
    """ "relpath:lineno" of the last visible frame (where skip was raised)."""
    frames = _visible_frames(exc)
    if not frames:
        return None
    frame, lineno = frames[-1]
    return f"{_relpath(frame.f_code.co_filename)}:{lineno}"


def crash_message(exc):
    """Return the crash message for an exception (reprcrash.message
    equivalent): the full exconly(tryshort=True) text including where-lines.
    The short summary truncates it to the first line when needed."""
    return _exconly(exc)


def crash_message_with_type(exc):
    """Like crash_message but never strips the exception-type prefix: a
    rewritten AssertionError reads "AssertionError: assert 4 < 4", not just
    "assert 4 < 4" (pytest-subtests keeps the type in SUBFAIL lines)."""
    text = "".join(traceback.format_exception_only(type(exc), exc)).rstrip("\n")
    return text or type(exc).__name__


def format_exception(exc, style="long"):
    if style == "no":
        return ""
    # A rich fixture-lookup error (unknown fixture requested by a test or
    # fixture): render the requesting def line(s), then the error string with
    # E/> markers, like upstream's FixtureLookupErrorRepr. No traceback frames.
    deflines = getattr(exc, "_fixture_lookup_deflines", None)
    if deflines is not None and style not in ("native", "line"):
        out = list(deflines)
        out.append("")
        errlines = getattr(exc, "_fixture_lookup_errstring", "").split("\n")
        if errlines:
            out.append(f"E       {errlines[0]}")
            out.extend(f">       {line}" for line in errlines[1:])
        return "\n".join(out)
    # --full-trace forces the long style (full source per frame), regardless of
    # the configured --tb (collection errors otherwise default to short).
    if _fulltrace and style not in ("native", "line"):
        style = "long"
    # pytest.fail(..., pytrace=False): no traceback, message only (with the
    # original exception's text when raised from an except block). --tb=line
    # still renders the one-line "path:lineno: Type: msg" form, so it falls
    # through to the line logic below.
    if not getattr(exc, "pytrace", True) and style != "line":
        parts = []
        context = exc.__context__
        if context is not None and not exc.__suppress_context__:
            parts.append(str(context))
            parts.append("")
            parts.append("During handling of the above exception, another exception occurred:")
        parts.append(str(getattr(exc, "msg", None) or ""))
        return "\n".join(parts)
    if style == "native":
        return "".join(traceback.format_exception(exc))
    # Exception groups render natively (upstream: the pytest-style frame
    # repr cannot show sub-exception trees). A non-group context exception
    # keeps its pytest-style block first, like upstream's chain repr.
    if isinstance(exc, BaseExceptionGroup):
        parts = []
        # __suppress_context__ only gates the __context__ fallback: CPython
        # sets it as a side effect of assigning __cause__ (e.g. `raise ... from
        # ...`, or multiprocessing's exception unpickling), so an explicit
        # cause must still be shown.
        if exc.__cause__ is not None:
            context = exc.__cause__
        elif exc.__context__ is not None and not exc.__suppress_context__:
            context = exc.__context__
        else:
            context = None
        if context is not None:
            parts.append(format_exception(context, style))
            parts.append("")
            if exc.__cause__ is not None:
                parts.append("The above exception was the direct cause of the following exception:")
            else:
                parts.append("During handling of the above exception, another exception occurred:")
            parts.append("")
        parts.append("".join(traceback.format_exception(exc, chain=False)).rstrip("\n"))
        return "\n".join(parts)

    chain_prefix = []
    # See the BaseExceptionGroup branch above: __suppress_context__ only
    # gates the __context__ fallback, never an explicit __cause__.
    if exc.__cause__ is not None:
        context = exc.__cause__
    elif exc.__context__ is not None and not exc.__suppress_context__:
        context = exc.__context__
    else:
        context = None
    if context is not None:
        chain_prefix.append(format_exception(context, style))
        chain_prefix.append("")
        if exc.__cause__ is not None:
            chain_prefix.append(
                "The above exception was the direct cause of the following exception:"
            )
        else:
            chain_prefix.append(
                "During handling of the above exception, another exception occurred:"
            )
        chain_prefix.append("")

    frames = _visible_frames(exc)
    if not frames:
        if isinstance(exc, LookupError):
            exc_lines = _exception_lines(exc)
            body = "\n".join(f"E   {line}" for line in exc_lines)
        else:
            body = "".join(traceback.format_exception(exc, chain=False))
        if chain_prefix:
            return "\n".join(chain_prefix) + "\n" + body
        return body

    if style == "line":
        frame, lineno = frames[-1]
        message = _exception_lines(exc)[0]
        return f"{_relpath(frame.f_code.co_filename)}:{lineno}: {message}"

    lines = []
    if style == "short":
        for index, (frame, lineno) in enumerate(frames):
            lines.extend(_format_short_frame(frame, lineno))
            # The last frame carries the E lines; locals (-l) follow each
            # frame, indented under it.
            if index == len(frames) - 1:
                for entry in _exception_lines(exc):
                    lines.append(_markup(f"E   {entry}", 1, 31))
            lines.extend(_format_locals(frame, " " * 8))
        body = "\n".join(lines)
        if chain_prefix:
            return "\n".join(chain_prefix) + "\n" + body
        return body

    # long (default): every frame shows its full source block with the
    # failing line marked, frames separated by the "_ _ _" rule; the last
    # frame carries the E lines (aligned under the failing line's indent,
    # like pytest) and the exception name.
    for index, (frame, lineno) in enumerate(frames):
        last = index == len(frames) - 1
        if index > 0:
            lines.append("")
        lines.extend(_format_args_line(frame))
        block, fail_indent = _source_block(frame, lineno)
        lines.extend(block)
        if last:
            e_prefix = "E" + " " * (3 + fail_indent)
            for entry in _exception_lines(exc):
                lines.append(_markup(f"{e_prefix}{entry}", 1, 31))
        # -l / --showlocals: the frame's locals between the source/E block
        # and the "file:line:" location, each on its own line at column 0.
        local_lines = _format_locals(frame, "")
        if local_lines:
            lines.append("")
            lines.extend(local_lines)
        lines.append("")
        suffix = type(exc).__name__ if last else ""
        lines.append(_location_line(frame.f_code, lineno, suffix))
        if not last:
            lines.append("_ " * 40)
    # The long repr opens with a blank line, separating it from the section
    # header (pytest's "FAILURES"/"ERRORS" entry banners).
    body = "\n" + "\n".join(lines)
    if chain_prefix:
        return "\n".join(chain_prefix) + "\n" + body
    return body


def format_plugin_import_error(exc):
    """upstream's print_plugin_import_error for a PluginImportFailure: the
    'Error while loading plugin "<name>".' header, then a short-style
    traceback of its cause."""
    cause = exc.__cause__ if exc.__cause__ is not None else exc
    lines = [_markup(f'Error while loading plugin "{exc}".', 1, 31)]
    frames = [
        (frame, lineno)
        for frame, lineno in _visible_frames(cause)
        if not ("<" in frame.f_code.co_filename and ">" in frame.f_code.co_filename)
        and "importlib" not in frame.f_code.co_filename.split("/")
        and "/pytest/_pluginmanager.py" not in frame.f_code.co_filename
    ]
    if not frames:
        lines.extend(_markup(f"E   {entry}", 1, 31) for entry in _exception_lines(cause))
        return "\n".join(lines)
    for index, (frame, lineno) in enumerate(frames):
        lines.extend(_format_short_frame(frame, lineno))
        if index == len(frames) - 1:
            lines.extend(_markup(f"E   {entry}", 1, 31) for entry in _exception_lines(cause))
    return "\n".join(lines)


def format_conftest_import_error(exc, conftest_path):
    """upstream's print_conftest_import_error: an "ImportError while loading
    conftest '<path>'." header, then a short-style traceback of `exc` with
    dynamically-generated frames dropped (upstream's filter_traceback
    "is_generated" check) — this drops the frozen importlib frames from the
    machinery used to load the conftest itself, e.g. "<frozen
    importlib._bootstrap_external>", which have no real source to show."""
    lines = [_markup(f"ImportError while loading conftest '{conftest_path}'.", 1, 31)]
    frames = [
        (frame, lineno)
        for frame, lineno in _visible_frames(exc)
        if not ("<" in frame.f_code.co_filename and ">" in frame.f_code.co_filename)
    ]
    if not frames:
        lines.extend(_markup(f"E   {entry}", 1, 31) for entry in _exception_lines(exc))
        return "\n".join(lines)
    for index, (frame, lineno) in enumerate(frames):
        lines.extend(_format_short_frame(frame, lineno))
        if index == len(frames) - 1:
            lines.extend(_markup(f"E   {entry}", 1, 31) for entry in _exception_lines(exc))
    return "\n".join(lines)
