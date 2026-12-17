"""Run the GTK print loop outside GPUI, with a single local PDF as input."""
import sys
from pathlib import Path

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Poppler", "0.18")
gi.require_foreign("cairo")
from gi.repository import GLib, Gtk, Poppler

GLib.set_prgname("unibrow-print")
GLib.set_application_name("Unibrow Print")

document = Poppler.Document.new_from_file(Path(sys.argv[1]).as_uri(), None)
operation = Gtk.PrintOperation()
settings = Gtk.PrintSettings()
settings.set(Gtk.PRINT_SETTINGS_OUTPUT_URI, (Path.home() / "Unibrow.pdf").as_uri())
operation.set_print_settings(settings)
operation.set_job_name("Unibrow page")
operation.set_unit(Gtk.Unit.POINTS)
operation.set_n_pages(document.get_n_pages())
errors = []


def draw(job, context, index):
    # GI callbacks do not propagate exceptions to run().
    try:
        page = document.get_page(index)
        width, height = page.get_size()
        scale = min(context.get_width() / width, context.get_height() / height)
        cr = context.get_cairo_context()
        cr.translate((context.get_width() - scale * width) / 2,
                     (context.get_height() - scale * height) / 2)
        cr.scale(scale, scale)
        page.render_for_printing(cr)
    except Exception as error:
        errors.append(error)
        job.cancel()


operation.connect("draw-page", draw)
result = operation.run(Gtk.PrintOperationAction.PRINT_DIALOG, None)
if errors:
    raise errors[0]
if result == Gtk.PrintOperationResult.CANCEL:
    sys.exit(2)
if result != Gtk.PrintOperationResult.APPLY:
    sys.exit(1)
