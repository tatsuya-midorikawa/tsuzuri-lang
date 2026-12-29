Acme::Shop::Report.print_total
def | public io | Report.tz:5
sig: io def print_total :: ref [Line] -> unit
params: lines:ref
effects: io
callees (2): Acme::Shop::Cart.total, IO.puts
callers (1): Acme::Shop::Main.main
