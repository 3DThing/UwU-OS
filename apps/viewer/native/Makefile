PREFIX ?= /usr
OUTPUT ?= libuwu-viewer-mesh.so
CXXFLAGS ?= -O2
CPPFLAGS += -I$(PREFIX)/include -I$(PREFIX)/include/opencascade $(shell pkg-config --cflags epoxy gdk-pixbuf-2.0 gio-2.0)
LDLIBS += $(shell pkg-config --libs epoxy gdk-pixbuf-2.0 gio-2.0) -lassimp -lTKDESTEP -lTKDEVRML -lTKDEIGES -lTKXSBase -lTKMesh -lTKTopAlgo -lTKBRep -lTKMath -lTKernel
ifneq ($(PREFIX),/usr)
LDFLAGS += -L$(PREFIX)/lib -Wl,--disable-new-dtags,-rpath,$(PREFIX)/lib
endif

.PHONY: module
module:
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) -std=c++17 -fPIC -shared -Wl,-z,defs $(LDFLAGS) model.cpp cad.cpp render.cpp $(LDLIBS) -o "$(OUTPUT)"
