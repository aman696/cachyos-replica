.PHONY: check test test-host test-kvm lint
test: test-host
check:
	scripts/check.sh
test-host:
	scripts/test-host.sh
test-kvm:
	scripts/test-kvm.sh
lint:
	scripts/lint.sh
