.PHONY: test test-host test-kvm fixture
test: test-host
test-host:
	scripts/test-host.sh
test-kvm:
	scripts/test-kvm.sh
fixture:
	m3/make-fixture.sh
