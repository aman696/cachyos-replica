.PHONY: test test-host test-kvm lint
test: test-host
test-host:
	scripts/test-host.sh
test-kvm:
	scripts/test-kvm.sh
lint:
	scripts/lint.sh
