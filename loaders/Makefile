# Top-level Makefile for all boot loaders

.PHONY: all rom stage2 imageb clean

all: rom stage2 imageb

rom:
	$(MAKE) -C rom

stage2:
	$(MAKE) -C stage2

imageb:
	$(MAKE) -C imageb

clean:
	$(MAKE) -C rom clean
	$(MAKE) -C stage2 clean
	$(MAKE) -C imageb clean
