import importlib
def run():
    et = importlib.import_module('xml.etree.ElementTree'); return et.fromstring('<a><b>x</b></a>').find('b').text
