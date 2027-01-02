// Integer geometry for a 192 by 128 night scene rendered through GLES 3.
// The CPU oracle works in lower-left GL coordinates. PNG rows are top first.
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl3.h>
#include <zlib.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { W = 192, H = 128, BORDER = 4 };
static uint8_t pixels[H][W][4];
static const uint32_t colors[] = {
    0x39243b, 0x11203d, 0x29385b, 0xeee3b2, 0x857653, 0x32435e,
    0x1c384b, 0x295569, 0x599196, 0x202a3e, 0xc28c79, 0xdbc8ac,
    0xe7ad64, 0x92acba,
};
enum { GUARD, SKY, HAZE, MOON, BEAM, RIDGE, DEEP, WATER, CREST, CLIFF,
       BRICK, PAINT, LAMP, STAR, NCOLORS };
_Static_assert(NCOLORS == sizeof(colors) / sizeof(colors[0]), "palette mismatch");

static const char *vertex =
    "#version 300 es\n"
    "void main(){ vec2 p=vec2((gl_VertexID<<1)&2,gl_VertexID&2);"
    "gl_Position=vec4(p*2.0-1.0,0.0,1.0); }";

static const char *fragment =
    "#version 300 es\n"
    "precision highp float; precision highp int;\n"
    "uniform highp vec3 palette[14]; out vec4 frag;\n"
    "void main(){ ivec2 p=ivec2(gl_FragCoord.xy); int x=p.x,y=p.y;"
    "int c=y<66?2:1;"
    "if(y>64 && (19*x+37*y+3*x*y)%239==7)c=13;"
    "ivec2 q=p-ivec2(49,91); if(q.x*q.x+q.y*q.y<=15*15)c=3;"
    "int d=135-x;"
    "if(d>=0 && d<92 && abs(y-85)*10<=d && c!=3)c=4;"
    "int h=48+abs((x+11)%48-24)/3+abs(x%33-16)/4;"
    "if(y<h)c=5;"
    "if(y<46){ c=y<22?6:7; if((y+2)%6==0 && (x+3*y)%31<9)c=8; }"
    "int shore=18+(x-100)/3+abs((x+9)%20-10)/3;"
    "if(x>=100 && y<shore)c=9;"
    "int halfw=5+(75-y)/11;"
    "if(y>=30 && y<=76 && abs(x-141)<=halfw)c=((y/8)%2==0)?10:11;"
    "if(y>=77 && y<=80 && abs(x-141)<=10)c=9;"
    "if(y>=81 && y<=88 && abs(x-141)<=6)c=(abs(x-141)==6||x==141)?9:12;"
    "if(y>=89 && y<97 && abs(x-141)<=97-y)c=10;"
    "frag=vec4(palette[c],1.0); }";

static int expected(int x, int y) {
    if (x < BORDER || x >= W-BORDER || y < BORDER || y >= H-BORDER) return GUARD;
    int dx = abs(x-141);
    if (y >= 89 && y < 97 && dx <= 97-y) return BRICK;
    if (y >= 81 && y <= 88 && dx <= 6) return dx == 6 || dx == 0 ? CLIFF : LAMP;
    if (y >= 77 && y <= 80 && dx <= 10) return CLIFF;
    if (y >= 30 && y <= 76 && dx <= 5+(75-y)/11) return y/8%2 ? PAINT : BRICK;
    if (x >= 100 && y < 18+(x-100)/3+abs((x+9)%20-10)/3) return CLIFF;
    if (y < 46) {
        if (y%6 == 4 && (x+3*y)%31 < 9) return CREST;
        return y < 22 ? DEEP : WATER;
    }
    if (y < 48+abs((x+11)%48-24)/3+abs(x%33-16)/4) return RIDGE;
    int mx = x-49, my = y-91;
    if (mx*mx+my*my <= 225) return MOON;
    if (x > 43 && x <= 135 && abs(y-85)*10 <= 135-x) return BEAM;
    if (y > 64 && (19*x+37*y+3*x*y)%239 == 7) return STAR;
    return y < 66 ? HAZE : SKY;
}

static void die(const char *s) {
    fprintf(stderr, "%s\n", s);
    exit(1);
}

static GLuint shader(GLenum stage, const char *src) {
    GLuint sh = glCreateShader(stage);
    glShaderSource(sh, 1, &src, NULL);
    glCompileShader(sh);
    GLint ok = 0;
    glGetShaderiv(sh, GL_COMPILE_STATUS, &ok);
    if (!ok) {
        char log[1024] = {0};
        glGetShaderInfoLog(sh, (GLsizei)sizeof(log), NULL, log);
        fprintf(stderr, "shader compile failed %s\n", log);
        exit(1);
    }
    return sh;
}

static void render(void) {
    GLuint program = glCreateProgram();
    GLuint vs = shader(GL_VERTEX_SHADER, vertex), fs = shader(GL_FRAGMENT_SHADER, fragment);
    glAttachShader(program, vs);
    glAttachShader(program, fs);
    glLinkProgram(program);
    GLint linked = 0;
    glGetProgramiv(program, GL_LINK_STATUS, &linked);
    if (!linked) {
        char log[1024] = {0};
        glGetProgramInfoLog(program,(GLsizei)sizeof(log),NULL,log);
        fprintf(stderr,"program link failed %s\n",log);
        exit(1);
    }
    GLuint tex, fbo;
    glGenTextures(1, &tex);
    glBindTexture(GL_TEXTURE_2D, tex);
    glTexStorage2D(GL_TEXTURE_2D, 1, GL_RGBA8, W, H);
    glGenFramebuffers(1, &fbo);
    glBindFramebuffer(GL_FRAMEBUFFER, fbo);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
    if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE)
        die("RGBA8 framebuffer incomplete");
    glViewport(0,0,W,H);
    glDisable(GL_DITHER);
    glClearColor(57.0f/255,36.0f/255,59.0f/255,1.0f);
    glClear(GL_COLOR_BUFFER_BIT);
    glEnable(GL_SCISSOR_TEST);
    glScissor(BORDER,BORDER,W-2*BORDER,H-2*BORDER);
    GLfloat palette[NCOLORS][3];
    for (unsigned i=0; i<NCOLORS; i++) {
        for (int j=0; j<3; j++)
            palette[i][j] = (GLfloat)((colors[i] >> (16-8*j)) & 255) / 255;
    }
    glUseProgram(program);
    GLint uniform = glGetUniformLocation(program,"palette[0]");
    if (uniform < 0) die("missing palette uniform");
    glUniform3fv(uniform, NCOLORS, &palette[0][0]);
    glDrawArrays(GL_TRIANGLES,0,3);
    glFinish();
    glReadPixels(0,0,W,H,GL_RGBA,GL_UNSIGNED_BYTE,pixels);
    GLenum err = glGetError();
    if (err != GL_NO_ERROR) {
        fprintf(stderr,"GLES error 0x%x\n",err);
        exit(1);
    }
    glDeleteFramebuffers(1,&fbo);
    glDeleteTextures(1,&tex);
    glDeleteProgram(program);
    glDeleteShader(vs);
    glDeleteShader(fs);
}

static int validate(void) {
    unsigned counts[NCOLORS] = {0}, wrong = 0, guard_wrong = 0;
    for (int y=0; y<H; y++) for (int x=0; x<W; x++) {
        int c = expected(x,y);
        const uint8_t *p = pixels[y][x];
        uint32_t rgb = (uint32_t)p[0]<<16 | (uint32_t)p[1]<<8 | p[2];
        if (rgb == colors[c] && p[3] == 255) {
            counts[c]++;
        } else {
            if (wrong < 6) fprintf(stderr,"pixel (%d,%d) rgba=%06x%02x expected=%06xff\n",
                                   x,y,rgb,p[3],colors[c]);
            wrong++;
            guard_wrong += c == GUARD;
        }
    }
    for (unsigned i=0; i<NCOLORS; i++)
        if (!counts[i]) { fprintf(stderr,"palette region %u absent\n",i); return 0; }
    printf("readback=%ux%u guard=%u guard_errors=%u moon=%u lamp=%u water_crests=%u pixel_errors=%u rgba_crc32=%08lx\n",
           W,H,counts[GUARD],guard_wrong,counts[MOON],counts[LAMP],counts[CREST],wrong,
           (unsigned long)crc32(0,(const Bytef *)pixels,sizeof(pixels)));
    return wrong == 0;
}

static void be32(uint8_t out[4], uint32_t n) {
    for (unsigned i=0; i<4; i++) out[i] = (uint8_t)(n>>(24-8*i));
}

static int chunk(FILE *f, const char type[4], const uint8_t *data, uint32_t n) {
    uint8_t length[4], sum[4];
    be32(length,n);
    uLong crc = crc32(0,(const Bytef *)type,4);
    if (n) crc = crc32(crc,data,n);
    be32(sum,(uint32_t)crc);
    return fwrite(length,1,4,f)==4 && fwrite(type,1,4,f)==4 &&
           (!n || fwrite(data,1,n,f)==n) && fwrite(sum,1,4,f)==4;
}

static int save_png(const char *path) {
    static uint8_t rows[H][1+3*W];
    for (int row=0; row<H; row++)
        for (int x=0; x<W; x++) memcpy(&rows[row][1+3*x],pixels[H-1-row][x],3);
    uLongf size = compressBound(sizeof(rows));
    uint8_t *zip = malloc(size);
    if (!zip || compress2(zip,&size,(const Bytef *)rows,sizeof(rows),6)!=Z_OK) {
        free(zip);
        return 0;
    }
    uint8_t header[13] = {0};
    be32(header,W); be32(header+4,H); header[8]=8; header[9]=2;
    FILE *f = fopen(path,"wb");
    int ok = f && fwrite("\x89PNG\r\n\x1a\n",1,8,f)==8 && chunk(f,"IHDR",header,13) &&
             chunk(f,"IDAT",zip,(uint32_t)size) && chunk(f,"IEND",NULL,0);
    if (f && fclose(f)) ok=0;
    free(zip);
    return ok;
}

int main(int argc, char **argv) {
    int reference = 0;
    const char *png = NULL;
    for (int i=1; i<argc; i++) {
        if (!strcmp(argv[i],"--reference")) reference = 1;
        else if (!strcmp(argv[i],"--png") && i+1<argc) png = argv[++i];
        else die("Usage zink-scene [--reference] [--png output.png]");
    }
    setvbuf(stdout,NULL,_IOLBF,0);
    puts(reference ? "mode=SOFTWARE_REFERENCE" : "mode=GV11B_HARDWARE");
    EGLDisplay dpy = eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA,EGL_DEFAULT_DISPLAY,NULL);
    EGLint major=0,minor=0;
    if (dpy == EGL_NO_DISPLAY || !eglInitialize(dpy,&major,&minor)) {
        fprintf(stderr,"surfaceless EGL initialization failed 0x%x\n",eglGetError());
        return 1;
    }
    if (!eglBindAPI(EGL_OPENGL_ES_API)) die("cannot bind GLES");
    const EGLint attrs[] = {EGL_SURFACE_TYPE,EGL_PBUFFER_BIT,EGL_RENDERABLE_TYPE,
                             EGL_OPENGL_ES3_BIT,EGL_RED_SIZE,8,EGL_GREEN_SIZE,8,EGL_BLUE_SIZE,8,EGL_NONE};
    EGLConfig conf;
    EGLint count=0;
    if (!eglChooseConfig(dpy,attrs,&conf,1,&count) || count!=1) die("missing GLES3 EGL config");
    const EGLint ctxattrs[] = {EGL_CONTEXT_CLIENT_VERSION,3,EGL_NONE};
    EGLContext ctx = eglCreateContext(dpy,conf,EGL_NO_CONTEXT,ctxattrs);
    if (ctx==EGL_NO_CONTEXT || !eglMakeCurrent(dpy,EGL_NO_SURFACE,EGL_NO_SURFACE,ctx)) {
        fprintf(stderr,"surfaceless GLES3 context failed 0x%x\n",eglGetError()); return 1;
    }
    const char *r=(const char *)glGetString(GL_RENDERER);
    const char *v=(const char *)glGetString(GL_VERSION);
    const char *vendor=(const char *)glGetString(GL_VENDOR);
    GLint gl_major=0;
    glGetIntegerv(GL_MAJOR_VERSION,&gl_major);
    printf("EGL=%d.%d EGL_vendor=%s GL_vendor=%s GL_version=%s GL_renderer=%s\n",
           major,minor,eglQueryString(dpy,EGL_VENDOR),vendor?vendor:"?",v?v:"?",r?r:"?");
    if (gl_major<3 || !r || !strstr(r,"zink Vulkan ")) die("requires a Zink GLES3 renderer");
    if (reference) {
        if (!strstr(r,"llvmpipe") || !strstr(r,"MESA_LLVMPIPE")) die("requires the lavapipe software reference");
    } else if (!strstr(r,"NVK GV11B") || !strstr(r,"(MESA_NVK)")) {
        die("requires Zink backed by NVIDIA GV11B and Mesa NVK");
    }
    render();
    if (!validate()) die("raster validation failed");
    if (png && !save_png(png)) die("PNG write failed");
    if (!eglMakeCurrent(dpy,EGL_NO_SURFACE,EGL_NO_SURFACE,EGL_NO_CONTEXT) ||
        !eglDestroyContext(dpy,ctx) || !eglTerminate(dpy)) die("EGL teardown failed");
    puts(reference ? "PASS SOFTWARE_REFERENCE" : "PASS GV11B_HARDWARE");
    return 0;
}
