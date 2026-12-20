.PHONY: test test-host test-kvm fixture lint
test: test-host
test-host:
	scripts/test-host.sh
test-kvm:
	scripts/test-kvm.sh
fixture:
	m3/make-fixture.sh
lint:
	scripts/lint.sh
